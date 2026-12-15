//go:build linux || darwin

package gateway

import (
	"bytes"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/vaultfence"
	"golang.org/x/oauth2"
)

func startStagedLoginFixture(t *testing.T, g *Gateway, provider *fakeMCPAuthServer, label string) (string, string) {
	t.Helper()
	return startStagedLoginRequest(t, g, map[string]any{"url": provider.URL + "/mcp", "label": label, "modules": []string{"github.com/fixture/module"}})
}

func startStagedLoginRequest(t *testing.T, g *Gateway, input map[string]any) (string, string) {
	t.Helper()
	var started struct {
		Login        string `json:"login"`
		AuthorizeURL string `json:"authorize_url"`
	}
	localCall(t, g.options.Home, http.MethodPost, "/api/mcp/logins", input, &started)
	return started.Login, started.AuthorizeURL
}

func finishStagedLoginFixture(t *testing.T, g *Gateway, id, authorizeURL string) map[string]string {
	t.Helper()
	response, err := http.Get(authorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.Request.URL.Query().Get("oauth_login") != id {
		t.Fatalf("callback did not return to its attempt: %s", response.Request.URL.Path)
	}
	var status map[string]string
	localCall(t, g.options.Home, http.MethodGet, "/api/mcp/logins/"+id, nil, &status)
	return status
}

func TestVaultStagedOAuthLoginSealsReplicatesAndRecovers(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, _ := stageFenceGateway(t, f, "a")
	peer, _ := stageFenceGateway(t, f, "b")
	provider := newFakeMCPAuthServer(t)
	const clientID, clientSecret = "fixture-staged-client", "fixture-staged-client-secret"
	id, authorizeURL := startStagedLoginRequest(t, g, map[string]any{"url": provider.URL + "/mcp", "label": "staged fixture",
		"modules": []string{"github.com/fixture/module"}, "client_id": clientID, "client_secret": clientSecret, "scopes": []string{"fixture:read", "fixture:write"}})
	parsed, err := url.Parse(authorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	params := parsed.Query()
	scopes := strings.Fields(params.Get("scope"))
	slices.Sort(scopes)
	if params.Get("client_id") != clientID || !slices.Equal(scopes, []string{"fixture:read", "fixture:write"}) || strings.Contains(authorizeURL, clientSecret) {
		t.Fatal("pre-registered login changed the browser arguments or revealed its client secret")
	}
	challenge := params.Get("code_challenge")
	provider.mu.Lock()
	provider.onLogin = func(r *http.Request) {
		actor, grant, err := f.authority.Load().Pending(r.Context())
		if err != nil || actor != "a" || grant.Subject != id || grant.Kind != vaultfence.OAuthExchange || grant.Phase != vaultfence.Started {
			t.Errorf("provider reached before durable authorization: %v", err)
		}
		if gotID, secret, ok := r.BasicAuth(); !ok || gotID != clientID || secret != clientSecret {
			t.Error("staged confidential login changed client authentication")
		}
		if challenge == "" || oauth2.S256ChallengeFromVerifier(r.Form.Get("code_verifier")) != challenge || r.Form.Get("resource") != provider.URL+"/mcp" {
			t.Error("provider did not receive the browser's PKCE verifier and resource")
		}
	}
	provider.mu.Unlock()
	f.dropFinish.Store(true)
	if status := finishStagedLoginFixture(t, g, id, authorizeURL); status["status"] != "failed" {
		t.Fatalf("lost finish did not surface through login status: %v", status)
	}
	row, receipt, err := g.store.Credentials().CommittedMCPLogin(ctx, testBrowserEmail, id)
	cell, cellErr := readMCPSealedCell(row)
	if err != nil || cellErr != nil || cell.Generation != 1 || cell.Revision != 1 || receipt.Actor != "a" || provider.loginAttempts.Load() != 1 {
		t.Fatalf("new sealed credential and commit receipt did not survive lost finish: %v %v", err, cellErr)
	}
	if strings.Contains(row.State, "at-1") || strings.Contains(row.State, "rt-1") || strings.Contains(row.State, clientSecret) || row.Client != "" {
		t.Fatal("stored row disclosed provider credentials")
	}
	site, err := peer.store.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	changes, _, err := g.store.Replicator().Changes(ctx, 0, site, 4<<20)
	if err != nil {
		t.Fatal(err)
	}
	if slices.ContainsFunc(changes, func(change state.Change) bool { return change.Table == "mcp_login_commits" }) {
		t.Fatal("local login receipt entered the replication log")
	}
	changes = slices.DeleteFunc(changes, func(change state.Change) bool {
		return change.Table != "mcp_credentials" && change.Table != "mcp_credential_approvals"
	})
	for _, change := range changes {
		if bytes.Contains(change.Value.Data, []byte("rt-1")) || bytes.Contains(change.Value.Data, []byte("at-1")) || bytes.Contains(change.Value.Data, []byte(clientSecret)) {
			t.Fatal("provider credentials appeared in replication")
		}
	}
	if err := peer.store.Replicator().Apply(ctx, changes); err != nil {
		t.Fatal(err)
	}
	rows, err := peer.store.Credentials().MCPForAccount(ctx, testBrowserEmail)
	if err != nil || len(rows) != 1 || rows[0].State != row.State || !slices.Equal(rows[0].Plugins, []string{"github.com/fixture/module"}) {
		t.Fatalf("peer did not get the same encrypted row and approvals: %v", err)
	}
	if _, _, err := peer.store.Credentials().CommittedMCPLogin(ctx, testBrowserEmail, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("replication conferred recovery authority: %v", err)
	}
	// Use the original reader and unconditionally force the original Go codec.
	key := fenceTestKey
	_, old, err := openSealedMCP(vaultCodec{codec: native.SecretCodec{}, key: &key}, rows[0])
	if err != nil || old.State.Token == nil || old.State.Token.RefreshToken != "rt-1" || old.Client.ClientID != clientID || old.Client.ClientSecret != clientSecret || old.Client.AuthStyle != int(oauth2.AuthStyleInHeader) {
		t.Fatalf("old reader could not open the staged login or find its actual client auth style: %v", err)
	}
	bridgeBody, err := NodeRequest(ctx, peer.options.Home, http.MethodGet, "/api/mcp/credentials/"+row.ID+"/secret")
	var delivery mcpBridgeSecret
	if err != nil || json.Unmarshal(bridgeBody, &delivery) != nil || delivery.Generation != cell.Generation || bridgeAuthorization(delivery) != "Bearer at-1" {
		t.Fatalf("the peer's authorized bridge could not use the replicated OAuth record: %v", err)
	}
	if bytes.Contains(bridgeBody, []byte("rt-1")) || bytes.Contains(bridgeBody, []byte(clientSecret)) || provider.refreshes.Load() != 0 {
		t.Fatal("bridge delivery disclosed another credential or refreshed a usable grant")
	}
	if _, _, err := g.store.Credentials().CommittedMCPLogin(ctx, "other@example.test", id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("receipt was accessible to another account: %v", err)
	}
	if _, err := g.store.DB.ExecContext(ctx, "UPDATE mcp_credentials SET state=json_set(state,'$.sealed_payload','ZmFrZQ==') WHERE id=?", row.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := NodeRequest(ctx, g.options.Home, http.MethodPost, "/api/mcp/logins/"+id+"/finish"); err == nil {
		t.Fatal("receipt recovered with altered ciphertext")
	}
	if _, err := g.store.DB.ExecContext(ctx, "UPDATE mcp_credentials SET state=? WHERE id=?", row.State, row.ID); err != nil {
		t.Fatal(err)
	}
	const otherAccount = "other@example.test"
	testBrowserSession(t, g.auth, otherAccount, "another-browser-fixture")
	otherRequest := httptest.NewRequest(http.MethodPost, "/api/mcp/logins/"+id+"/finish", nil)
	otherRequest.SetPathValue("login", id)
	otherResponse := httptest.NewRecorder()
	g.finishCommittedMCPLogin(otherResponse, otherRequest.WithContext(session.WithActor(ctx, session.BrowserActor(otherAccount))))
	if otherResponse.Code != http.StatusNotFound {
		t.Fatalf("another account could finish the login: %d", otherResponse.Code)
	}
	f.restart()
	f.dropFinish.Store(false)
	for range 2 {
		var reply map[string]string
		localCall(t, g.options.Home, http.MethodPost, "/api/mcp/logins/"+id+"/finish", nil, &reply)
		if reply["credential_id"] != row.ID || provider.loginAttempts.Load() != 1 {
			t.Fatal("receipt recovery changed the credential or repeated the provider exchange")
		}
	}
	provider.mu.Lock()
	provider.onLogin = nil
	provider.mu.Unlock()
	replacement, replacementURL := startStagedLoginFixture(t, g, provider, "staged fixture")
	if status := finishStagedLoginFixture(t, g, replacement, replacementURL); status["status"] != "connected" || status["credential_id"] != row.ID {
		t.Fatalf("staged re-login changed row identity: %v", status)
	}
	replaced, _, err := g.store.Credentials().CommittedMCPLogin(ctx, testBrowserEmail, replacement)
	newCell, cellErr := readMCPSealedCell(replaced)
	if err != nil || cellErr != nil || newCell.Generation != 2 || newCell.Revision != 2 || provider.loginAttempts.Load() != 2 {
		t.Fatalf("staged replacement did not advance one generation: %v %v", err, cellErr)
	}
	if _, _, err := g.store.Credentials().CommittedMCPLogin(ctx, testBrowserEmail, id); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("earlier receipt could still release the replacement: %v", err)
	}
}

func TestVaultStagedOAuthLoginKeepsUnresolvedExchange(t *testing.T) {
	for _, fault := range []string{"lost token response", "failed receipt write"} {
		t.Run(fault, func(t *testing.T) {
			ctx := t.Context()
			f := startFenceFixture(t)
			g, _ := stageFenceGateway(t, f, "a")
			provider := newFakeMCPAuthServer(t)
			if fault == "lost token response" {
				provider.mu.Lock()
				provider.dropLoginResponse = true
				provider.mu.Unlock()
			} else if _, err := g.store.DB.ExecContext(ctx, "CREATE TRIGGER test_mcp_login_abort BEFORE INSERT ON mcp_login_commits BEGIN SELECT RAISE(ABORT, 'fixture receipt failure'); END"); err != nil {
				t.Fatal(err)
			}
			id, authorizeURL := startStagedLoginRequest(t, g, map[string]any{"url": provider.URL + "/mcp", "label": "fault fixture",
				"client_id": "fixture-explicit", "client_secret": "fixture-client-secret", "modules": []string{"github.com/fixture/module"}})
			if status := finishStagedLoginFixture(t, g, id, authorizeURL); status["status"] != "failed" {
				t.Fatalf("failed exchange did not surface: %v", status)
			}
			rows, err := g.store.Credentials().MCPForAccount(ctx, testBrowserEmail)
			if err != nil || len(rows) != 0 {
				t.Fatalf("failed exchange or receipt exposed a partially saved login: %v", err)
			}
			var approvals int
			if err := g.store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM mcp_credential_approvals").Scan(&approvals); err != nil || approvals != 0 {
				t.Fatalf("failed login leaked approvals: %v", err)
			}
			f.restart()
			_, pending, err := f.authority.Load().Pending(ctx)
			if err != nil || pending.Subject != id || pending.Phase != vaultfence.Started || provider.loginAttempts.Load() != 1 {
				t.Fatalf("ambiguous outcome did not stay fenced: %v", err)
			}
			if _, err := NodeRequest(ctx, g.options.Home, http.MethodPost, "/api/mcp/logins/"+id+"/finish"); err == nil {
				t.Fatal("login could be recovered without a local commit receipt")
			}
			_, anotherURL := startStagedLoginFixture(t, g, provider, "another fixture")
			response, err := http.Get(anotherURL)
			if err != nil {
				t.Fatal(err)
			}
			response.Body.Close()
			if provider.loginAttempts.Load() != 1 {
				t.Fatal("another browser login reached the provider despite the pending grant")
			}
		})
	}
}

func TestVaultStagedOAuthLoginRejectsLegacyReplacement(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, _ := stageFenceGateway(t, f, "a")
	provider := newFakeMCPAuthServer(t)
	const label = "legacy fixture"
	row := state.MCPCredential{Account: testBrowserEmail, Kind: mcp.CredentialOAuth, Match: provider.URL + "/mcp", Label: label, State: `{"generation":1}`}
	if _, err := g.store.Credentials().SaveMCP(ctx, row, "fixture-legacy", nil); err != nil {
		t.Fatal(err)
	}
	if _, _, err := g.startMCPLogin(testBrowserEmail, mcpLoginInput{URL: row.Match, Label: label}); err == nil || !strings.Contains(err.Error(), "seal the legacy") || provider.loginAttempts.Load() != 0 {
		t.Fatalf("staged callback admitted a plaintext replacement: %v", err)
	}
}

func TestVaultStagedOAuthLoginRejectsSupersededSnapshot(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	g, _ := stageFenceGateway(t, f, "a")
	provider := newFakeMCPAuthServer(t)
	const label = "changed fixture"
	initial, initialURL := startStagedLoginFixture(t, g, provider, label)
	status := finishStagedLoginFixture(t, g, initial, initialURL)
	if status["status"] != "connected" {
		t.Fatalf("could not establish prior staged OAuth login: %v", status)
	}
	const competing = `{"generation":1,"status":"needs_login","token":{"access_token":"competing-fixture"}}`
	provider.mu.Lock()
	provider.onLogin = func(r *http.Request) {
		// Simulate arrival of a same-generation sealed state during the provider call.
		if err := g.withVaultReader(func(codec vaultCodec) error {
			_, err := g.store.Credentials().SetMCPState(r.Context(), status["credential_id"], competing, nil, func(previous, next state.MCPCredential) (string, error) {
				return sealMCP(codec, previous, next)
			})
			return err
		}); err != nil {
			t.Errorf("could not install competing sealed state: %v", err)
		}
	}
	provider.mu.Unlock()
	replacement, replacementURL := startStagedLoginFixture(t, g, provider, label)
	if status := finishStagedLoginFixture(t, g, replacement, replacementURL); status["status"] != "failed" {
		t.Fatalf("stale provider result overwrote a changed row: %v", status)
	}
	current, err := g.loadMCPCredential(ctx, status["credential_id"])
	if err != nil || current.State.Status != mcpStatusNeedsLogin || current.State.Token == nil || current.State.Token.AccessToken != "competing-fixture" {
		t.Fatalf("competing state was not preserved: %v", err)
	}
	if _, _, err := g.store.Credentials().CommittedMCPLogin(ctx, testBrowserEmail, replacement); !errors.Is(err, sql.ErrNoRows) || provider.loginAttempts.Load() != 2 {
		t.Fatalf("stale result received a receipt or dispatched again: %v", err)
	}
}
