package paths

import (
	"cmp"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
)

// ClearGitLocalEnv removes Git's per-repository overrides before tests open
// their own checkouts. Keep the list in sync with git rev-parse --local-env-vars.
func ClearGitLocalEnv() {
	for _, key := range [...]string{
		"GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_CONFIG",
		"GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS", "GIT_DIR", "GIT_GRAFT_FILE",
		"GIT_IMPLICIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_NO_REPLACE_OBJECTS",
		"GIT_OBJECT_DIRECTORY", "GIT_PREFIX", "GIT_REPLACE_REF_BASE",
		"GIT_SHALLOW_FILE", "GIT_WORK_TREE",
	} {
		_ = os.Unsetenv(key)
	}
}

// agentHomeVariables relocate an agent's sign-in or configuration away from the user's home. Tests
// clear them so every agent resolves its default paths under the temporary home.
var agentHomeVariables = [...]string{
	"CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "GROK_HOME",
	"OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "OPENCODE_DATA_DIR", "PI_CODING_AGENT_DIR", "PI_CONFIG_DIR", "PI_PROFILE",
	"OMP_PROFILE", "CURSOR_DATA_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
}

// RunIsolated runs a test binary with HOME, USERPROFILE, APPDATA, LOCALAPPDATA and AGENTPACK_HOME in
// a fresh temporary directory and every agent home variable cleared, so a gateway, worker or harness
// a test starts can never read, renew or delete the developer's real agent sign-ins or reach their
// Tailscale daemon. Go's and Cargo's caches keep their resolved locations. A test binary re-run as a
// child keeps its parent's directory.
func RunIsolated(m interface{ Run() int }) int {
	ClearGitLocalEnv()
	if home := os.Getenv("AGENTPACK_TEST_HOME"); home != "" {
		isolateTestNetwork(home)
		return m.Run()
	}
	RestoreUserEnvironment()
	root, err := os.MkdirTemp("", "agentpack-test-home-")
	if err != nil {
		panic(err)
	}
	set := map[string]string{}
	if out, err := exec.Command("go", "env", "-json", "GOCACHE", "GOMODCACHE", "GOPATH", "GOENV").Output(); err == nil {
		_ = json.Unmarshal(out, &set)
	}
	if home, err := os.UserHomeDir(); err == nil {
		set["CARGO_HOME"] = cmp.Or(os.Getenv("CARGO_HOME"), filepath.Join(home, ".cargo"))
		set["RUSTUP_HOME"] = cmp.Or(os.Getenv("RUSTUP_HOME"), filepath.Join(home, ".rustup"))
	}
	home := filepath.Join(root, "home")
	set["HOME"], set["USERPROFILE"] = home, home
	set["APPDATA"], set["LOCALAPPDATA"] = filepath.Join(home, "AppData", "Roaming"), filepath.Join(home, "AppData", "Local")
	set["AGENTPACK_HOME"] = filepath.Join(root, "agentpack")
	set["AGENTPACK_TEST_HOME"] = set["AGENTPACK_HOME"]
	for key, value := range set {
		if value != "" {
			_ = os.Setenv(key, value)
		}
	}
	for _, key := range agentHomeVariables {
		_ = os.Unsetenv(key)
	}
	isolateTestNetwork(set["AGENTPACK_TEST_HOME"])
	if err := os.MkdirAll(home, 0o700); err != nil {
		panic(err)
	}
	code := m.Run()
	_ = os.RemoveAll(root)
	return code
}

func isolateTestNetwork(home string) {
	_ = os.Setenv("TS_SOCKET", filepath.Join(home, "no-tailscale.sock"))
	_ = os.Setenv("AGENTPACK_ACTIVE_PROBES", "0")
	_ = os.Unsetenv("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY")
}
