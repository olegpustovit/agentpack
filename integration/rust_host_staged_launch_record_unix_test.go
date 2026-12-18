//go:build darwin || linux

package integration

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/pelletier/go-toml/v2"

	"github.com/olegpustovit/agentpack/internal/environment"
)

func recordStagedLaunchInputs(t *testing.T, target, project, source, cacheKey, fake string) bool {
	t.Helper()
	if target == "agy" || goParityFixtureDir(t) == "" {
		return false
	}
	home := os.Getenv("AGENTPACK_HOME")
	roots := [][2]string{
		{project, "project"}, {source, "source"},
		{os.Getenv("HOME"), "user"}, {os.Getenv("XDG_CONFIG_HOME"), "xdg"},
		{os.Getenv("OPENCODE_CONFIG_DIR"), "opencode"}, {os.Getenv("PI_CODING_AGENT_DIR"), "omp-agent"},
	}
	paths := []string{home, "$ROOT/home"}
	for _, root := range roots {
		paths = append(paths, root[0], "$ROOT/"+root[1])
	}
	normalize := strings.NewReplacer(paths...)
	stub, err := os.ReadFile(fake)
	if err != nil {
		t.Fatal(err)
	}
	files := []stagingReplayFile{{Path: "stub", Mode: 0700, Body: string(stub)}}
	for _, root := range roots {
		files = append(files, captureStagingReplayTree(t, root[0], root[1], normalize)...)
	}
	for _, relative := range []string{"cache/" + cacheKey, "omp"} {
		files = append(files, captureStagingReplayTree(t, filepath.Join(home, relative), "home/"+relative, normalize)...)
	}
	recordGoParity(t, "files.json", files)
	return true
}

func recordStagedLaunch(t *testing.T, target, mode, project, bundle string, argv [][]byte, inventory any, withMCP, withHooks bool) {
	t.Helper()
	stage := filepath.Dir(bundle)
	if target == "grok" || target == "cursor" {
		stage = filepath.Dir(stage)
	}
	native := bundle
	if target != "omp" {
		native = string(argv[1])
	}
	normalize := strings.NewReplacer(native, "$NATIVE", bundle, "$BUNDLE", project, "$ROOT/project", os.Getenv("AGENTPACK_HOME"), "$ROOT/home")
	args := make([]string, len(argv))
	for i, arg := range argv {
		args[i] = normalize.Replace(string(arg))
	}
	read := func(path string) []byte {
		t.Helper()
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	result := map[string]any{"target": target, "mode": mode, "argv": args, "inventory": inventory, "hooks": withHooks}
	if withMCP {
		result["catalogue"] = string(read(filepath.Join(stage, "plugins", "agentpack-bundle", "mcp-code-servers.json")))
		switch target {
		case "grok":
			var config map[string]any
			if err := toml.Unmarshal(read(filepath.Join(native, "config.toml")), &config); err != nil {
				t.Fatal(err)
			}
			result["grok_config"] = config
		case "cursor":
			result["config"] = string(read(filepath.Join(native, ".cursor", "mcp.json")))
		case "opencode":
			result["config"] = string(read(filepath.Join(bundle, "opencode.json")))
		case "omp":
			result["config"] = string(read(filepath.Join(bundle, ".mcp.json")))
		}
	}
	if withHooks && target == "cursor" {
		result["cursor_hooks"] = stagedCursorHooks(t, native, bundle)
	}
	if withHooks && target == "grok" {
		result["lsp"] = json.RawMessage(read(filepath.Join(native, "lsp.json")))
	}
	recordGoParity(t, "launch.json", []any{result})
}

func stagedCursorHooks(t *testing.T, home, bundle string) any {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(home, ".cursor", "hooks.json"))
	if err != nil {
		t.Fatal(err)
	}
	var config struct {
		Version int                         `json:"version"`
		Hooks   map[string][]map[string]any `json:"hooks"`
	}
	if err := json.Unmarshal(data, &config); err != nil {
		t.Fatal(err)
	}
	canonical, err := filepath.EvalSymlinks(bundle)
	if err != nil {
		t.Fatal(err)
	}
	normalize := strings.NewReplacer(canonical, "$BUNDLE", bundle, "$BUNDLE")
	for _, entries := range config.Hooks {
		for _, hook := range entries {
			if command, _ := hook["command"].(string); command != "" {
				if _, args, ok := strings.Cut(command, " hook-exec "); ok {
					hook["command"] = "agentpack hook-exec " + normalize.Replace(args)
				}
			}
		}
	}
	pre := config.Hooks["preToolUse"]
	if len(pre) != 4 || pre[0]["command"] != "native-fixture-hook" ||
		!strings.Contains(fmt.Sprint(pre[1]["command"]), " --event PermissionRequest ") ||
		!strings.Contains(fmt.Sprint(pre[2]["command"]), " --event PreToolUse ") ||
		!strings.Contains(fmt.Sprint(pre[3]["command"]), " hook-exec code-mode ") {
		t.Fatalf("unexpected effective Cursor hooks: %v", pre)
	}
	return config
}

func stagedLaunchProbe(t *testing.T, data []byte) []environment.ObservedProperty {
	t.Helper()
	var receipt environment.Receipt
	if err := json.Unmarshal(data, &receipt); err != nil {
		t.Fatal(err)
	}
	if len(receipt.Properties) != 3 {
		t.Fatalf("OpenCode probe properties: %v", receipt.Properties)
	}
	for i := range receipt.Properties {
		receipt.Properties[i].EvidenceDigest = ""
		receipt.Properties[i].EvidenceRef = ""
	}
	return receipt.Properties
}
