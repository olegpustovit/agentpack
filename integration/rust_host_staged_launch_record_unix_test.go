//go:build darwin || linux

package integration

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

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
