package claude

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func TestCrewCredentialOnlyCopiesClaudeAccessToken(t *testing.T) {
	t.Setenv("ANTHROPIC_API_KEY", "other-account-api-key")
	t.Setenv("CLAUDE_CODE_OAUTH_TOKEN", "ambient-oauth")
	credential := []byte(`{"claudeAiOauth":{"accessToken":"account-access","refreshToken":"account-refresh","expiresAt":4102444800000},"mcpOAuth":{"external":"other-secret"}}`)
	token, err := crewAccessToken(credential)
	if err != nil {
		t.Fatal(err)
	}
	adapter, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	home, work := t.TempDir(), t.TempDir()
	launch, err := launchCrew(base.LaunchContext{WorkspaceRoot: work, Crew: &base.CrewLaunch{Adapter: adapter, Native: adapter, Home: home, OAuthToken: token}})
	if err != nil {
		t.Fatal(err)
	}
	env := launch.Cmd.Env
	if !slices.Contains(env, "CLAUDE_CODE_OAUTH_TOKEN=account-access") || !slices.Contains(env, "HOME="+home) {
		t.Fatal("approved access token or private home missing")
	}
	for _, wrong := range []string{"other-account-api-key", "ambient-oauth", "account-refresh", "other-secret"} {
		for _, value := range env {
			if strings.Contains(value, wrong) {
				t.Fatal("another credential leaked")
			}
		}
	}
	if _, err := os.Stat(filepath.Join(home, ".credentials.json")); !os.IsNotExist(err) {
		t.Fatal("credential copied to disk")
	}
	for name, bad := range map[string][]byte{
		"no account credential": []byte(`{"mcpOAuth":{"external":"other-secret"}}`),
		"invalid JSON":          []byte(`{`),
		"expired":               []byte(`{"claudeAiOauth":{"accessToken":"account-access","expiresAt":1}}`),
		"invalid token":         []byte(`{"claudeAiOauth":{"accessToken":"bad\nvalue"}}`),
		"oversized":             make([]byte, 1<<20+1),
	} {
		t.Run(name, func(t *testing.T) {
			if token, err := crewAccessToken(bad); token != "" || err == nil {
				t.Fatal("accepted an unusable credential")
			}
		})
	}
}

func TestCrewAdapterMountsOnlyItsPinnedModuleRoot(t *testing.T) {
	modules := filepath.Join(t.TempDir(), "node_modules")
	for _, tc := range []struct{ path, want string }{
		{filepath.Join(modules, "@agentclientprotocol", "claude-agent-acp", "dist", "index.js"), modules},
		{filepath.Join(filepath.Dir(modules), "cache", "@agentclientprotocol", "claude-agent-acp", "dist", "index.js"), ""},
		{filepath.Join(modules, "other-adapter", "dist", "index.js"), ""},
	} {
		got, err := crewAdapterModules(tc.path)
		if got != tc.want || (err != nil) != (tc.want == "") {
			t.Fatalf("module root for %q = %q, %v", tc.path, got, err)
		}
	}
}
