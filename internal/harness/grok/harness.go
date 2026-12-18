package grok

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/olegpustovit/agentpack/internal/artifacts"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/pelletier/go-toml/v2"
)

var artifactLayout = artifacts.Layout{
	NativeKinds:   []artifacts.Kind{artifacts.Skill, artifacts.Command, artifacts.Agent},
	CommandFields: []string{"description", "name"},
	CommandKeys:   []string{"agent", "allowed-tools", "argument-hint", "arguments", "context", "disable-model-invocation", "model", "subtask"},
	SkillKeys:     artifacts.SkillExtraKeys, AgentKeys: artifacts.AgentExtraKeys,
}

func New() base.Harness {
	return base.Harness{Target: base.Grok, Artifacts: &artifactLayout, PlannedSettings: planSettings, UserRoots: nativeUserRoots, Root: stagedRoot, Reset: resetPaths, Setup: prepare, ProjectMCP: planMCP, ProjectLSP: planLSP, Guidance: injectGuidance, Check: verify, Launch: launch, LaunchACP: acpLaunch, CodeMode: true, Inheritance: base.Inheritance{
		Note: "Grok reads real ~/.grok and ~/.claude in addition to GROK_HOME",
		Paths: func(string) []string {
			return base.HomeFiles(".grok/config.toml", ".grok/hooks", ".claude/settings.json")
		},
		Seed: func() (string, string) { return base.HomeFile(".grok/config.toml") },
	}}
}

func nativeUserRoots(home string) []string {
	return []string{filepath.Join(home, ".claude"), filepath.Join(home, ".grok")}
}

var nativePlan = base.NativePlanFor(base.Grok)

type commandPlan struct {
	Argv []string `json:"argv"`
	Env  []string `json:"env"`
}

func readCommandPlan(result []string, envCount int) (commandPlan, bool) {
	if len(result) <= 1+envCount || result[0] != "plan" {
		return commandPlan{}, false
	}
	return commandPlan{Argv: result[1+envCount:], Env: result[1 : 1+envCount]}, true
}

func launchCommandPlan(ctx base.LaunchContext, home string, plan func(uint32, ...string) []string) commandPlan {
	workspace := ctx.WorkspaceRoot
	if workspace == "" && !base.HasFlagValue(ctx.Arguments, "--cwd") {
		workspace = base.WorkspaceRoot(ctx.ProjectRoot)
	}
	if command, ok := readCommandPlan(plan(12, append([]string{home, workspace, strconv.FormatBool(ctx.Yolo)}, ctx.Arguments...)...), 1); ok {
		return command
	}
	flags := plan(1)
	if len(flags) != 2 {
		flags = []string{"--cwd", "--always-approve"}
	}
	arguments := append([]string(nil), ctx.Arguments...)
	if !base.HasFlagValue(arguments, flags[0]) {
		if workspace == "" {
			workspace = base.WorkspaceRoot(ctx.ProjectRoot)
		}
		arguments = append([]string{flags[0], workspace}, arguments...)
	}
	if ctx.Yolo {
		arguments = base.PrependOnce(arguments, flags[1])
	}
	return commandPlan{Argv: arguments, Env: []string{"GROK_HOME=" + home}}
}

func launch(ctx base.LaunchContext) (*exec.Cmd, func() error, error) {
	binary, err := base.Grok.Resolve()
	if err != nil {
		return nil, nil, err
	}
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return nil, nil, err
	}
	return commandForHome(binary, home, launchCommandPlan(ctx, home, nativePlan))
}

func commandForHome(binary, home string, plan commandPlan) (*exec.Cmd, func() error, error) {
	if err := loadSharedCredentials(home); err != nil {
		return nil, nil, err
	}
	command := exec.Command(binary, plan.Argv...)
	command.Env = append(os.Environ(), plan.Env...)
	return command, func() error { return persistCredentials(home) }, nil
}
func stagedRoot(ctx base.StageContext) (string, error) {
	return paths.StagingBundleDir(ctx.ProjectRoot, ctx.Mode.Name(), "grok")
}
func resetPaths(ctx base.StageContext) ([]string, error) {
	root, err := paths.StagingSubdir(ctx.ProjectRoot, ctx.Mode.Name(), "grok")
	if err != nil {
		return nil, err
	}
	return []string{root}, nil
}
func prepare(ctx base.StageContext) error {
	bundle, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(bundle, 0o755); err != nil {
		return err
	}
	if err := os.WriteFile(filepath.Join(bundle, "plugin.json"), []byte(`{"name":"agentpack-bundle"}`), 0o644); err != nil {
		return err
	}
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	if err := os.MkdirAll(home, 0o755); err != nil {
		return err
	}
	if err := seedHome(home, bundle); err != nil {
		return err
	}
	if native, ok := nativeHome(); ok {
		if err := prepareHistory(home, native); err != nil {
			return err
		}
	}
	if keepAttribution() {
		return nil
	}
	return writeAttribution(home)
}
func seedHome(staged, bundle string) error {
	for _, name := range []string{"config.toml", "skills", "agents", "commands", "plugins", "AGENTS.md"} {
		if err := os.RemoveAll(filepath.Join(staged, name)); err != nil {
			return err
		}
	}
	if home, err := os.UserHomeDir(); err == nil {
		configHome := filepath.Join(home, ".grok")
		if err := native.CopyStageSeed(configHome, staged, []string{"config.toml", "skills", "agents", "commands", "plugins"}); err != nil {
			return err
		}
		for _, name := range []string{"auth.json", "mcp_credentials.json"} {
			source, dest := filepath.Join(configHome, name), filepath.Join(staged, name)
			if _, err := os.Lstat(dest); os.IsNotExist(err) {
				if info, err := os.Stat(source); err == nil && info.Mode().IsRegular() {
					data, err := os.ReadFile(source)
					if err != nil {
						return err
					}
					if err := os.WriteFile(dest, data, 0o600); err != nil {
						return err
					}
				}
			}
		}
	}
	if err := enableBundle(filepath.Join(staged, "config.toml")); err != nil {
		return err
	}
	// Grok trusts plugins under GROK_HOME/plugins. A [plugins].paths entry stays
	// disabled, and a trusted plugin still omits its skills until it is named in
	// [plugins].enabled.
	return linkTrustedPlugin(staged, bundle)
}
func enableBundle(path string) error {
	var seed []byte
	if data, err := os.ReadFile(path); err == nil {
		seed = data
	} else if !os.IsNotExist(err) {
		return err
	}
	data, err := EnableBundleData(seed)
	if err != nil {
		return fmt.Errorf("%s: %w", path, err)
	}
	return os.WriteFile(path, data, 0o644)
}

func planSettings(_ mcp.Entries) (base.SettingsProjection, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return base.SettingsProjection{}, err
	}
	seed, err := base.ReadMCPSeed(filepath.Join(home, ".grok", "config.toml"))
	if err != nil {
		return base.SettingsProjection{}, err
	}
	data, err := EnableBundleData(seed)
	if err != nil {
		return base.SettingsProjection{}, fmt.Errorf("plan Grok plugin settings: %w", err)
	}
	digest, err := base.MCPTOMLScopeDigest(data, "plugins")
	return base.SettingsProjection{
		RelativePath:  "config.toml",
		Section:       "plugins",
		SectionDigest: digest,
		MergeOrder:    []string{"user ~/.grok/config.toml", "enable agentpack-bundle while retaining enabled plugins"},
	}, err
}

func EnableBundleData(seed []byte) ([]byte, error) {
	root := make(map[string]any)
	if len(seed) != 0 {
		if err := toml.Unmarshal(seed, &root); err != nil {
			return nil, err
		}
	}
	plugins, ok := root["plugins"].(map[string]any)
	if root["plugins"] != nil && !ok {
		return nil, fmt.Errorf("plugins must be a TOML table")
	}
	if plugins == nil {
		plugins = make(map[string]any)
		root["plugins"] = plugins
	}
	var enabled []string
	switch raw := plugins["enabled"].(type) {
	case nil:
	case []any:
		for _, value := range raw {
			text, ok := value.(string)
			if !ok {
				return nil, fmt.Errorf("plugins.enabled must be an array of strings")
			}
			enabled = append(enabled, text)
		}
	case []string:
		enabled = append(enabled, raw...)
	default:
		return nil, fmt.Errorf("plugins.enabled must be an array of strings")
	}
	if !slices.Contains(enabled, "agentpack-bundle") {
		enabled = append(enabled, "agentpack-bundle")
	}
	plugins["enabled"] = enabled
	data, err := toml.Marshal(root)
	if err != nil {
		return nil, err
	}
	return data, nil
}
func linkTrustedPlugin(home, bundle string) error {
	dir := filepath.Join(home, "plugins")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	dest := filepath.Join(dir, "agentpack-bundle")
	if info, err := os.Lstat(dest); err == nil {
		if info.Mode()&os.ModeSymlink == 0 {
			return fmt.Errorf("%s exists and is not an agentpack symlink", dest)
		}
		if err := os.Remove(dest); err != nil {
			return err
		}
	} else if !os.IsNotExist(err) {
		return err
	}
	return os.Symlink(bundle, dest)
}
func writeAttribution(home string) error {
	path := filepath.Join(home, "AGENTS.md")
	data, _ := os.ReadFile(path)
	if strings.Contains(string(data), "<!-- agentpack:no-attribution:begin -->") {
		return nil
	}
	output := strings.TrimRight(string(data), "\n")
	if output == "" {
		output = "# AGENTS.md"
	}
	output += "\n\n<!-- agentpack:no-attribution:begin -->\n" + strings.TrimSpace(base.NoAttributionBody) + "\n<!-- agentpack:no-attribution:end -->\n"
	return os.WriteFile(path, []byte(output), 0o644)
}
func planMCP(entries mcp.Entries, ctx base.StageContext) (base.MCPProjection, error) {
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return base.MCPProjection{}, err
	}
	seedPath := ""
	if ctx.StagedRoots == nil {
		if userHome, err := os.UserHomeDir(); err == nil {
			seedPath = filepath.Join(userHome, ".grok", "config.toml")
		}
	} else {
		seedPath = filepath.Join(home, "config.toml")
	}
	seed, err := base.ReadMCPSeed(seedPath)
	if err != nil {
		return base.MCPProjection{}, err
	}
	if ctx.StagedRoots == nil {
		seed, err = EnableBundleData(seed)
		if err != nil {
			return base.MCPProjection{}, err
		}
	}
	inputPath := seedPath
	if ctx.StagedRoots != nil {
		if userHome, err := os.UserHomeDir(); err == nil {
			inputPath = filepath.Join(userHome, ".grok", "config.toml")
		}
	}
	input, err := base.ReadMCPInput(inputPath)
	if err != nil {
		return base.MCPProjection{}, err
	}
	data, warnings, shadowed, err := MergeMCPData(seed, entries)
	if err != nil {
		return base.MCPProjection{}, err
	}
	return base.NewMCPProjection(entries, base.MCPProjectedFile{
		Path: filepath.Join(home, "config.toml"), Contents: data, Scope: "mcp_servers",
		MergeOrder: base.MCPMergeOrder("user config (existing names win)"),
	}, warnings, shadowed, []base.MCPProjectedInput{input})
}
func injectGuidance(blob string, ctx base.StageContext) error {
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	return base.WriteGuidance(filepath.Join(home, "AGENTS.md"), blob)
}
func verify(ctx base.StageContext) error {
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return err
	}
	bundle, err := stagedRoot(ctx)
	if err != nil {
		return err
	}
	for _, path := range []string{filepath.Join(home, "config.toml"), filepath.Join(bundle, "plugin.json")} {
		if _, err := os.Stat(path); err != nil {
			return fmt.Errorf("grok staging missing %s: %w", path, err)
		}
	}
	target, err := os.Readlink(filepath.Join(home, "plugins", "agentpack-bundle"))
	if err != nil || target != bundle {
		return fmt.Errorf("grok staging plugin is not the current mode bundle")
	}
	config, err := os.ReadFile(filepath.Join(home, "config.toml"))
	if err != nil {
		return err
	}
	var settings struct {
		Plugins struct {
			Enabled []string `toml:"enabled"`
		} `toml:"plugins"`
	}
	if err := toml.Unmarshal(config, &settings); err != nil {
		return err
	}
	if !slices.Contains(settings.Plugins.Enabled, "agentpack-bundle") {
		return fmt.Errorf("grok staging config does not enable agentpack-bundle")
	}
	if native, ok := nativeHome(); ok {
		if err := verifyHistory(home, native); err != nil {
			return fmt.Errorf("grok durable session link does not resolve to native sessions")
		}
	}
	return nil
}
func keepAttribution() bool {
	switch os.Getenv("AGENTPACK_KEEP_ATTRIBUTION") {
	case "1", "true", "yes":
		return true
	default:
		return false
	}
}
