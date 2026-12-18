package integration

import (
	"os"
	"os/user"
	"path/filepath"
	"strings"
	"testing"
)

// isolateRustLaunchFixture also covers gateway children that inherit the environment.
func isolateRustLaunchFixture(t *testing.T) {
	t.Helper()
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	account, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	real, err := filepath.EvalSymlinks(account.HomeDir)
	if err != nil {
		t.Fatal(err)
	}
	inside := func(parent, path string) bool {
		relative, err := filepath.Rel(parent, path)
		return err == nil && relative != ".." && !strings.HasPrefix(relative, ".."+string(filepath.Separator))
	}
	for key, name := range map[string]string{
		"HOME": "user", "USERPROFILE": "user", "AGENTPACK_HOME": "agentpack",
		"APPDATA": "appdata", "LOCALAPPDATA": "localappdata", "GH_CONFIG_DIR": "gh-config",
		"AGENTPACK_STAGING_ROOT": "staging", "AGENTPACK_CONTINUITY_HOME": "continuity", "AGENTPACK_TEST_HOME": "test-home",
		"CODEX_HOME": "user/.codex", "CLAUDE_CONFIG_DIR": "user/.claude", "CLAUDE_SECURESTORAGE_CONFIG_DIR": "user/.claude",
		"CURSOR_HOME": "user/.cursor", "CURSOR_CONFIG_DIR": "user/.cursor", "CURSOR_DATA_DIR": "cursor-data", "GROK_HOME": "user/.grok",
		"OPENCODE_CONFIG_DIR": "opencode", "OPENCODE_HOME": "opencode-home", "OPENCODE_STATE_DIR": "opencode-state", "OPENCODE_DATA_DIR": "opencode-data",
		"GEMINI_CLI_HOME": "user", "GEMINI_HOME": "user/.gemini", "AGY_HOME": "user/.gemini", "ANTIGRAVITY_HOME": "user/.gemini",
		"PI_CONFIG_DIR": "omp", "PI_CODING_AGENT_DIR": "omp-agent", "OMP_HOME": "omp-home", "OMP_CONFIG_DIR": "omp-config",
		"XDG_CONFIG_HOME": "xdg/config", "XDG_DATA_HOME": "xdg/data",
		"XDG_CACHE_HOME": "xdg/cache", "XDG_STATE_HOME": "xdg/state", "XDG_RUNTIME_DIR": "xdg/run",
	} {
		path := filepath.Join(root, name)
		if err := os.MkdirAll(path, 0700); err != nil {
			t.Fatal(err)
		}
		resolved, err := filepath.EvalSymlinks(path)
		if err != nil || !inside(root, resolved) || inside(real, resolved) {
			t.Fatalf("%s must resolve under the fixture outside the account home: %q (%v)", key, resolved, err)
		}
		t.Setenv(key, resolved)
	}
	t.Setenv("DBUS_SESSION_BUS_ADDRESS", "unix:path="+filepath.Join(root, "dbus"))
	t.Setenv("TS_SOCKET", filepath.Join(root, "no-tailscale.sock"))
	t.Setenv("AGENTPACK_ACTIVE_PROBES", "0")
}
