package gateway

import (
	"encoding/json"
	"net/http"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

// "I add a secret and it should be available": a project secret the owner's Vault provides through
// exactly one connection reaches agents in that project with no binding step. Two candidates, or a
// session of another account, get nothing.
func TestOwnersOnlyVaultMatchReachesProjectAgents(t *testing.T) {
	checkOwnersOnlyVaultMatch(t, nil)
}

func checkOwnersOnlyVaultMatch(t *testing.T, setup func(*Gateway)) {
	t.Helper()
	g, origin := identityGateway(t, t.TempDir(), nil)
	if setup != nil {
		setup(g)
	}
	read := func(id string, gitOnly, masks bool) (network.AgentSecrets, error) {
		prepared, err := g.agentSecrets(t.Context(), id, gitOnly, masks)
		if err != nil {
			return network.AgentSecrets{}, err
		}
		if len(prepared.Env) != 0 {
			t.Fatal("project value entered the gateway environment map")
		}
		body, err := json.Marshal(prepared)
		if err != nil {
			return network.AgentSecrets{}, err
		}
		var worker network.AgentSecrets
		err = json.Unmarshal(body, &worker)
		return worker, err
	}
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = ? WHERE email=?", "fixture-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-session")
	h := g.Handler()
	checkout := gitRepo(t)
	value := "fixture-openrouter-value"
	save := func(label string) {
		credential, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialEnv, "", label, native.NewMCPEnvironment(map[string]string{"OPENROUTER_API_KEY": value}))
		if err != nil {
			t.Fatal(err)
		}
		if _, err := g.saveMCPCredential(t.Context(), credential); err != nil {
			t.Fatal(err)
		}
	}
	save("OpenRouter")
	declare := browserRequest(t, h, origin.String(), "owner-session", http.MethodPut, projectartifacts.AppEnvPath+"/OPENROUTER_API_KEY",
		map[string]any{"directory": checkout, "entry": map[string]any{"secret": true}})
	if declare.Code != 200 || !strings.Contains(declare.Body.String(), `"bound":true`) || strings.Contains(declare.Body.String(), value) {
		t.Fatalf("declare status=%d body=%s", declare.Code, declare.Body.String())
	}
	start := func(id, email string) {
		actor := session.BrowserActor(email)
		if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, Harness: "codex", Transport: "acp", Directory: checkout, StartedBy: &actor}); err != nil {
			t.Fatal(err)
		}
	}
	start("session-owner", testBrowserEmail)
	// Code mode commands (tools.sh) read the per-command git-only environment: a masking worker gets it.
	if secrets, err := read("session-owner", true, true); err != nil || secrets.Env["OPENROUTER_API_KEY"] != value || !slices.Contains(secrets.Masked, "OPENROUTER_API_KEY") {
		t.Fatalf("code mode command: masked=%v err=%v", secrets.Masked, err)
	}
	if secrets, _ := read("session-owner", true, false); secrets.Env["OPENROUTER_API_KEY"] != "" {
		t.Fatal("a worker that does not redact got the project secret")
	}
	secrets, err := read("session-owner", false, true)
	if err != nil || secrets.Env["OPENROUTER_API_KEY"] != value || !slices.Contains(secrets.Masked, "OPENROUTER_API_KEY") {
		t.Fatalf("owner's project agent: masked=%v has=%v err=%v", secrets.Masked, secrets.Env["OPENROUTER_API_KEY"] != "", err)
	}
	if _, err := g.store.DB.Exec("INSERT INTO users(email,role,incarnation,password_hash,created_at) SELECT 'other@example.com','member','other-inc',password_hash,created_at FROM users WHERE email=?", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	start("session-other", "other@example.com")
	if secrets, _ := read("session-other", false, true); secrets.Env["OPENROUTER_API_KEY"] != "" {
		t.Fatal("another account's agent got the owner's secret")
	}
	save("OpenRouter backup")
	if secrets, _ := read("session-owner", false, true); secrets.Env["OPENROUTER_API_KEY"] != "" {
		t.Fatal("an ambiguous match was given without a binding")
	}
}
