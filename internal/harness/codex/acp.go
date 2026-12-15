package codex

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const codexACPPackage = "@agentclientprotocol/codex-acp@2.8.0"

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	return acpLaunchWithPlan(ctx, base.EnsureACPAdapterExecutable, nativePlan)
}

func acpLaunchWithPlan(ctx base.LaunchContext, resolve func(context.Context, string) (string, error), plan planCall) (base.ACPLaunch, error) {
	bootstrap := acpBootstrapPlan(ctx, plan)
	binary, err := resolve(context.Background(), bootstrap.packageSpec)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	home, release, err := LeaseHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return base.ACPLaunch{}, err
	}
	keepLease := false
	defer func() {
		if !keepLease {
			_ = release()
		}
	}()
	if needsShortHome(home) {
		if shortDir, err := shortStagingCodexHome(ctx.ProjectRoot, ctx.Mode.Name()); err == nil {
			home = shortDir
		}
	}
	command := base.ACPAdapterCommand(binary)
	policy := bootstrap.policy
	command.Env = append(os.Environ(), policy[0]+home)
	overrides := map[string]any{}
	if policy[2] != "" {
		overrides[policy[2]] = false // wins over the subagent version a model selects
	}
	if policy[3] != "" {
		catalog, err := codeModeCatalog(command, home, plan)
		if err != nil {
			return base.ACPLaunch{}, err
		}
		overrides[policy[3]] = catalog
		servers, err := base.StagedCodeServers(ctx, base.Codex)
		if err != nil {
			return base.ACPLaunch{}, err
		}
		for name := range servers {
			overrides[policy[4]+name+policy[5]] = false // scripts reach it as mcp__<name>__*
		}
	}
	if len(overrides) > 0 {
		config, err := sessionConfig(os.Getenv("CODEX_CONFIG"), overrides)
		if err != nil {
			return base.ACPLaunch{}, err
		}
		command.Env = append(command.Env, policy[1]+config)
	}
	keepLease = true
	return base.ACPLaunch{
		Cmd: command, AdaptAgent: adaptAgentLine(home, plan), QueuesPrompts: bootstrap.queuesPrompts, Steers: bootstrap.steers,
		RepairSession:  func(ctx context.Context, id string) (string, error) { return repairThreadRollout(ctx, home, id, plan) },
		HistoryFailure: oversizedHistoryFailure,
		Release:        func() error { return finishLaunch(ctx, home, "", release, plan) },
	}, nil
}

var oversizedHistoryField = regexp.MustCompile(`input\[\d+\]\.(arguments|input)\b`)

func oversizedHistoryFailure(message string) bool {
	return strings.Contains(message, "1048576") && oversizedHistoryField.MatchString(message) &&
		(strings.Contains(message, "string_above_max_length") || strings.Contains(message, "string too long"))
}

// sessionConfig adds overrides to codex-acp's session config (CODEX_CONFIG, JSON of dotted keys).
func sessionConfig(existing string, overrides map[string]any) (string, error) {
	config := map[string]any{}
	if existing != "" {
		if err := json.Unmarshal([]byte(existing), &config); err != nil {
			return "", fmt.Errorf("CODEX_CONFIG is not a JSON object: %w", err)
		}
		if config == nil {
			return "", errors.New("CODEX_CONFIG is not a JSON object")
		}
	}
	maps.Copy(config, overrides)
	data, err := json.Marshal(config)
	return string(data), err
}

// codeModeCatalogFile is Codex's model catalog with its own tools removed, cached in its home.
const codeModeCatalogFile = "agentpack-code-mode-catalog.json"

// codeModeCatalog writes the model catalog of the Codex that adapter runs with every model's shell,
// apply_patch and own code mode removed and responses-lite off, so agentpack's code mode is its only way to act. Codex
// picks these per model from the catalog (tool_mode is code_mode_only for every current model),
// and model_catalog_json replaces the whole catalog. It returns the catalog's path.
// Each generation home gets a copy of the newest catalog of its mode's generations, so a rebuild does
// not run Codex again, and a failed read falls back to an older copy rather than refusing the chat.
// shortcut: a catalog is reused for a day; a model published since then is missing until it ages out.
func codeModeCatalog(adapter *exec.Cmd, home string, plan planCall) (string, error) {
	path := filepath.Join(home, codeModeCatalogFile)
	newest, newestTime := "", time.Time{}
	siblings, _ := filepath.Glob(filepath.Join(filepath.Dir(home), "*", codeModeCatalogFile))
	for _, candidate := range append(siblings, path) {
		if info, err := os.Stat(candidate); err == nil && info.ModTime().After(newestTime) {
			newest, newestTime = candidate, info.ModTime()
		}
	}
	reuse := func() (string, error) {
		if newest == path {
			return path, nil
		}
		data, err := os.ReadFile(newest)
		if err != nil {
			return "", err
		}
		if err := os.WriteFile(path, data, 0o600); err != nil {
			return "", err
		}
		return path, os.Chtimes(path, newestTime, newestTime) // the copy ages with its source
	}
	if newest != "" && time.Since(newestTime) < 24*time.Hour {
		return reuse()
	}
	codex := exec.Command(os.Getenv("CODEX_PATH"))
	if codex.Path == "" {
		// codex-acp starts the Codex package it depends on with node, as here.
		script := filepath.Join(filepath.Dir(adapter.Args[len(adapter.Args)-1]), "..", "..", "..", "@openai", "codex", "bin", "codex.js")
		codex = exec.Command(adapter.Path, script)
	}
	codex.Args = append(codex.Args, "debug", "models")
	codex.Env = append(os.Environ(), "CODEX_HOME="+home)
	out, err := codex.Output()
	if err != nil {
		if newest != "" {
			return reuse()
		}
		var exit *exec.ExitError
		if errors.As(err, &exit) && len(exit.Stderr) > 0 {
			err = fmt.Errorf("%w: %s", err, strings.TrimSpace(string(exit.Stderr[max(0, len(exit.Stderr)-500):])))
		}
		return "", fmt.Errorf("read Codex model catalog for code mode: %w", err)
	}
	data, err := withoutNativeTools(out, plan)
	if err != nil {
		return "", err
	}
	return path, os.WriteFile(path, data, 0o600)
}

func withoutNativeTools(catalog []byte, plan planCall) ([]byte, error) {
	var root map[string]any
	if err := json.Unmarshal(catalog, &root); err != nil {
		return nil, fmt.Errorf("invalid Codex model catalog: %w", err)
	}
	models, _ := root["models"].([]any)
	if len(models) == 0 {
		return nil, errors.New("Codex model catalog lists no models")
	}
	// Responses-lite's web.run is accepted only from Codex's own code mode.
	// With lite off, web search works in direct mode (verified on codex 0.169).
	overrides := map[string]any{"shell_type": "disabled", "apply_patch_tool_type": nil, "tool_mode": "direct", "use_responses_lite": false}
	if fields := plan(opCatalog); len(fields) == 1 {
		var values map[string]any
		if json.Unmarshal([]byte(fields[0]), &values) == nil && len(values) == 4 {
			overrides = values
		}
	}
	for _, item := range models {
		if model, ok := item.(map[string]any); ok {
			maps.Copy(model, overrides)
		}
	}
	return json.Marshal(root)
}
