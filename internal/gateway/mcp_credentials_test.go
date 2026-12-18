package gateway

import (
	"bufio"
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// fakeMCPAuthServer is an MCP server behind an OAuth server that rotates refresh tokens and rejects reuse.
type fakeMCPAuthServer struct {
	*httptest.Server
	mu                  sync.Mutex
	access              string
	refresh             string
	serial              int
	refreshes           atomic.Int32
	refreshAttempts     atomic.Int32
	onRefresh           func() // runs before the token endpoint answers a refresh
	dropRefreshResponse bool
	loginAttempts       atomic.Int32
	dropLoginResponse   bool
	loginError          string
	onLogin             func(*http.Request)
}

func newFakeMCPAuthServer(t *testing.T) *fakeMCPAuthServer {
	fake := &fakeMCPAuthServer{}
	mux := http.NewServeMux()
	fake.Server = httptest.NewServer(mux)
	t.Cleanup(fake.Close)
	mux.HandleFunc("GET /.well-known/oauth-protected-resource/mcp", func(w http.ResponseWriter, r *http.Request) {
		network.WriteJSON(w, map[string]any{"resource": fake.URL + "/mcp", "authorization_servers": []string{fake.URL}})
	})
	mux.HandleFunc("GET /.well-known/oauth-authorization-server", func(w http.ResponseWriter, r *http.Request) {
		network.WriteJSON(w, map[string]any{"issuer": fake.URL, "authorization_endpoint": fake.URL + "/authorize", "token_endpoint": fake.URL + "/token",
			"registration_endpoint": fake.URL + "/register", "revocation_endpoint": fake.URL + "/revoke", "response_types_supported": []string{"code"},
			"code_challenge_methods_supported": []string{"S256"}, "grant_types_supported": []string{"authorization_code", "refresh_token"}})
	})
	mux.HandleFunc("POST /register", func(w http.ResponseWriter, r *http.Request) {
		var metadata map[string]any
		_ = json.NewDecoder(r.Body).Decode(&metadata)
		metadata["client_id"] = "dynamic-client"
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusCreated)
		_ = json.NewEncoder(w).Encode(metadata)
	})
	// The browser's consent: send the code straight back to the gateway.
	mux.HandleFunc("GET /authorize", func(w http.ResponseWriter, r *http.Request) {
		query := r.URL.Query()
		http.Redirect(w, r, query.Get("redirect_uri")+"?code=granted&state="+url.QueryEscape(query.Get("state")), http.StatusFound)
	})
	mux.HandleFunc("POST /token", func(w http.ResponseWriter, r *http.Request) {
		_ = r.ParseForm()
		fake.mu.Lock()
		defer fake.mu.Unlock()
		switch r.Form.Get("grant_type") {
		case "authorization_code":
			fake.loginAttempts.Add(1)
			if fake.onLogin != nil {
				fake.onLogin(r)
			}
			if fake.loginError != "" {
				w.Header().Set("Content-Type", "application/json")
				w.WriteHeader(http.StatusBadRequest)
				_ = json.NewEncoder(w).Encode(map[string]string{"error": fake.loginError})
				return
			}
			if r.Form.Get("code") != "granted" || r.Form.Get("code_verifier") == "" {
				http.Error(w, `{"error":"invalid_grant"}`, http.StatusBadRequest)
				return
			}
		case "refresh_token":
			fake.refreshAttempts.Add(1)
			if r.Form.Get("refresh_token") != fake.refresh {
				w.Header().Set("Content-Type", "application/json")
				w.WriteHeader(http.StatusBadRequest)
				_, _ = w.Write([]byte(`{"error":"invalid_grant"}`))
				return
			}
			fake.refreshes.Add(1)
			if fake.onRefresh != nil {
				fake.onRefresh()
			}
		}
		fake.serial++
		fake.access, fake.refresh = fmt.Sprintf("at-%d", fake.serial), fmt.Sprintf("rt-%d", fake.serial)
		if (r.Form.Get("grant_type") == "refresh_token" && fake.dropRefreshResponse) || (r.Form.Get("grant_type") == "authorization_code" && fake.dropLoginResponse) {
			panic(http.ErrAbortHandler)
		}
		network.WriteJSON(w, map[string]any{"access_token": fake.access, "refresh_token": fake.refresh, "token_type": "bearer", "expires_in": 3600})
	})
	mux.HandleFunc("POST /mcp", func(w http.ResponseWriter, r *http.Request) {
		fake.mu.Lock()
		valid := fake.access != "" && r.Header.Get("Authorization") == "Bearer "+fake.access
		fake.mu.Unlock()
		if !valid {
			w.Header().Set("WWW-Authenticate", `Bearer resource_metadata="`+fake.URL+`/.well-known/oauth-protected-resource/mcp"`)
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		var message struct {
			ID     json.RawMessage `json:"id"`
			Method string          `json:"method"`
		}
		_ = json.NewDecoder(r.Body).Decode(&message)
		if len(message.ID) == 0 {
			w.WriteHeader(http.StatusAccepted)
			return
		}
		result := map[string]any{"tools": []any{}, "toolsets": r.Header.Get("X-Toolsets")}
		if message.Method == "initialize" {
			result = map[string]any{"protocolVersion": "2025-06-18", "capabilities": map[string]any{}, "serverInfo": map[string]any{"name": "fake", "version": "1"}}
			w.Header().Set("Mcp-Session-Id", "session-1")
		} else if r.Header.Get("MCP-Protocol-Version") != "2025-06-18" || r.Header.Get("Mcp-Session-Id") != "session-1" {
			http.Error(w, "missing session headers", http.StatusBadRequest)
			return
		}
		network.WriteJSON(w, map[string]any{"jsonrpc": "2.0", "id": message.ID, "result": result})
	})
	return fake
}

// expire makes the server reject the current access token, as after its expiry.
func (fake *fakeMCPAuthServer) expire() {
	fake.mu.Lock()
	fake.access = "expired"
	fake.mu.Unlock()
}

func startCredentialGateway(t *testing.T) (*Gateway, string) {
	t.Helper()
	home := t.TempDir()
	auth, err := testGatewayAuth(t, home)
	if err != nil {
		t.Fatal(err)
	}
	g := &Gateway{store: auth.store, auth: auth, local: network.NodeRecord{Secret: strings.Repeat("x", 64)}, options: GatewayOptions{Home: home}}
	server := httptest.NewUnstartedServer(nil)
	server.Config.Handler = http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { g.Handler().ServeHTTP(w, r) })
	server.Start()
	t.Cleanup(server.Close)
	g.origin, _ = url.Parse(server.URL)
	g.local.Address = server.Listener.Addr().String()
	data, _ := json.Marshal(g.local)
	if err := os.MkdirAll(filepath.Join(home, "network"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600); err != nil {
		t.Fatal(err)
	}
	return g, home
}

func localCall(t *testing.T, home, method, path string, input, output any) {
	t.Helper()
	var body []byte
	if input != nil {
		body, _ = json.Marshal(input)
	}
	data, err := NodeRequest(context.Background(), home, method, path, bytes.NewReader(body))
	if err != nil {
		t.Fatalf("%s %s: %v", method, path, err)
	}
	if output != nil {
		if err := json.Unmarshal(data, output); err != nil {
			t.Fatal(err)
		}
	}
}

// runTestBridge drives one bridge: initialize, initialized, then a tools/list per call of next.
func runTestBridge(t *testing.T, home, id, endpoint string) (next func() map[string]any, stop func()) {
	t.Helper()
	stdinReader, stdin := io.Pipe()
	stdoutReader, stdout := io.Pipe()
	done := make(chan struct{})
	go func() {
		defer close(done)
		_, _ = RunMCPBridge(context.Background(), MCPBridgeOptions{Home: home, ID: id, URL: endpoint, Headers: map[string]string{"X-Toolsets": "repos"}, Stdin: stdinReader, Stdout: stdout, Stderr: io.Discard})
		stdout.Close()
	}()
	lines := bufio.NewScanner(stdoutReader)
	read := func() map[string]any {
		t.Helper()
		if !lines.Scan() {
			t.Fatal("bridge closed its output")
		}
		var message map[string]any
		if err := json.Unmarshal(lines.Bytes(), &message); err != nil {
			t.Fatal(err)
		}
		if message["error"] != nil {
			t.Fatalf("bridge error: %v", message["error"])
		}
		return message
	}
	fmt.Fprintln(stdin, `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}`)
	read()
	fmt.Fprintln(stdin, `{"jsonrpc":"2.0","method":"notifications/initialized"}`)
	request := 1
	return func() map[string]any {
			request++
			fmt.Fprintf(stdin, `{"jsonrpc":"2.0","id":%d,"method":"tools/list"}`+"\n", request)
			return read()["result"].(map[string]any)
		}, func() {
			stdin.Close()
			<-done
		}
}

func (g *Gateway) loadMCPCredential(ctx context.Context, id string) (mcpCredential, error) {
	row, err := g.loadMCPRow(ctx, id)
	if err != nil {
		return mcpCredential{}, err
	}
	return g.decodeMCPCredential(row)
}

func (g *Gateway) listMCPCredentials(ctx context.Context, account string) ([]mcpCredential, error) {
	rows, err := g.store.Credentials().MCPForAccount(ctx, account)
	if err != nil {
		return nil, err
	}
	var credentials []mcpCredential
	for _, row := range rows {
		credential, err := g.decodeMCPCredential(row)
		if err != nil {
			return nil, err
		}
		credentials = append(credentials, credential)
	}
	return credentials, nil
}

func bridgeAuthorization(secret mcpBridgeSecret) string {
	header := make(http.Header)
	secret.Headers.Apply(header)
	return header.Get("Authorization")
}

func TestMCPCredentialOAuthReturnsToCrewWithoutPackageApproval(t *testing.T) {
	fake := newFakeMCPAuthServer(t)
	g, home := startCredentialGateway(t)
	const crewPage = "/agents/crew/moneyman"
	var started struct {
		Login        string `json:"login"`
		AuthorizeURL string `json:"authorize_url"`
	}
	localCall(t, home, http.MethodPost, "/api/mcp/logins", map[string]any{"url": fake.URL + "/mcp", "label": "Fixture", "return_to": crewPage}, &started)
	browser, err := http.Get(started.AuthorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	browser.Body.Close()
	if url := browser.Request.URL; url.Path != crewPage || url.Query().Get("oauth_login") != started.Login {
		t.Fatalf("browser ended at %s", url)
	}
	credentials, err := g.listMCPCredentials(t.Context(), testBrowserEmail)
	if err != nil || len(credentials) != 1 || len(credentials[0].Plugins) != 0 {
		t.Fatal("Crew OAuth did not save a login without package approvals")
	}
}

func TestMCPCredentialLegacyOAuthLoginKeepsWireAndGeneration(t *testing.T) {
	ctx := t.Context()
	provider := newFakeMCPAuthServer(t)
	g, home := startCredentialGateway(t)
	const oldModule, newModule = "github.com/fixture/old", "github.com/fixture/new"
	login := func(input map[string]any, want string) string {
		t.Helper()
		input["url"], input["label"] = provider.URL+"/mcp", "Legacy fixture"
		var started struct {
			Login        string `json:"login"`
			AuthorizeURL string `json:"authorize_url"`
		}
		localCall(t, home, http.MethodPost, "/api/mcp/logins", input, &started)
		browser, err := http.Get(started.AuthorizeURL)
		if err != nil {
			t.Fatal(err)
		}
		browser.Body.Close()
		var status map[string]string
		localCall(t, home, http.MethodGet, "/api/mcp/logins/"+started.Login, nil, &status)
		if status["status"] != want || strings.Contains(status["error"], "fixture-client-secret") || strings.Contains(status["error"], "rt-") {
			t.Fatalf("unexpected OAuth login outcome: %s", status["status"])
		}
		return status["credential_id"]
	}
	provider.mu.Lock()
	provider.onLogin = func(r *http.Request) {
		id, secret, ok := r.BasicAuth()
		if !ok || id != "fixture-client" || secret != "fixture-client-secret" {
			t.Error("preregistered client authentication changed")
		}
	}
	provider.mu.Unlock()
	id := login(map[string]any{"client_id": "fixture-client", "client_secret": "fixture-client-secret", "modules": []string{oldModule}}, "connected")
	before, err := g.store.Credentials().MCP(ctx, id)
	if err != nil {
		t.Fatal(err)
	}
	opened, err := g.decodeMCPCredential(before)
	if err != nil || before.Sealed || opened.State.Generation != 1 || opened.State.Token == nil || opened.State.Token.RefreshToken != "rt-1" ||
		opened.Client.ClientSecret != "fixture-client-secret" || opened.Client.Issuer != provider.URL || opened.Client.RevocationURL != provider.URL+"/revoke" ||
		opened.State.UpdatedBy != before.CreatedNode || opened.State.Token.IssuedAt.After(opened.State.UpdatedAt) {
		t.Fatalf("the legacy reader did not recognize the initial sign-in: %v", err)
	}
	// Round trip through the previous login writer's types, including omitted auth style.
	clientJSON, clientErr := json.Marshal(opened.Client)
	stateJSON, stateErr := json.Marshal(opened.State)
	if clientErr != nil || stateErr != nil || string(clientJSON) != before.Client || string(stateJSON) != before.State || provider.loginAttempts.Load() != 1 {
		t.Fatal("unstaged login changed the legacy wire cells")
	}

	provider.mu.Lock()
	provider.onLogin = nil
	provider.dropLoginResponse = true
	provider.mu.Unlock()
	login(map[string]any{"modules": []string{newModule}}, "failed")
	rows, err := g.store.Credentials().MCPForAccount(ctx, testBrowserEmail)
	if err != nil || len(rows) != 1 || rows[0].State != before.State || rows[0].Client != before.Client ||
		!slices.Equal(rows[0].Plugins, []string{oldModule}) || provider.loginAttempts.Load() != 2 {
		t.Fatalf("lost token response changed the stored credential or approvals: %v", err)
	}
	provider.mu.Lock()
	provider.dropLoginResponse = false
	provider.mu.Unlock()
	if got := login(map[string]any{"client_secret": "unused-fixture-secret", "modules": []string{newModule}}, "connected"); got != id {
		t.Fatal("unstaged re-login changed the credential ID")
	}

	peer, _ := startCredentialGateway(t)
	site, err := peer.store.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	changes, _, err := g.store.Replicator().Changes(ctx, 0, site, 4<<20)
	if err != nil {
		t.Fatal(err)
	}
	changes = slices.DeleteFunc(changes, func(change state.Change) bool {
		return change.Table != "mcp_credentials" && change.Table != "mcp_credential_approvals"
	})
	if err := peer.store.Replicator().Apply(ctx, changes); err != nil {
		t.Fatal(err)
	}
	rows, err = peer.store.Credentials().MCPForAccount(ctx, testBrowserEmail)
	if err != nil || len(rows) != 1 || rows[0].ID != id || !slices.Equal(rows[0].Plugins, []string{newModule, oldModule}) {
		t.Fatalf("older peer did not receive the same connection and approvals: %v", err)
	}
	opened, err = peer.decodeMCPCredential(rows[0])
	if err != nil || opened.State.Generation != 2 || opened.State.Token == nil || opened.State.Token.AccessToken != "at-3" ||
		opened.Client.ClientID != "dynamic-client" || opened.Client.ClientSecret != "" || provider.loginAttempts.Load() != 3 {
		t.Fatalf("older peer did not read the replacement generation: %v", err)
	}
}

func TestMCPCredentialPreRegisteredOAuthCallbackAndError(t *testing.T) {
	provider := newFakeMCPAuthServer(t)
	g, home := startCredentialGateway(t)
	const secret = "fixture-provider-echo"
	start := func() (id, authorizeURL string) {
		t.Helper()
		var login map[string]string
		localCall(t, home, http.MethodPost, "/api/mcp/logins", map[string]string{
			"url": provider.URL + "/mcp", "label": "Fixture", "client_id": "fixture-client", "client_secret": secret,
		}, &login)
		return login["login"], login["authorize_url"]
	}
	id, authorizeURL := start()
	browserURL, err := url.Parse(authorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	callback := func(state, outcome string) {
		t.Helper()
		request := g.origin.JoinPath("/mcp-oauth/callback")
		request.RawQuery = url.Values{"state": {state}, "error": {"access_denied"}}.Encode()
		response, err := client.Get(request.String())
		if err != nil {
			t.Fatal(err)
		}
		response.Body.Close()
		location, err := response.Location()
		if err != nil || response.StatusCode != http.StatusSeeOther || location.Query().Get("callback") != outcome ||
			response.Header.Get("Cache-Control") != "no-store" || response.Header.Get("Referrer-Policy") != "no-referrer" {
			t.Fatal("callback changed the redirect or privacy headers", err)
		}
		if outcome == "denied" && location.Query().Get("oauth_login") != id {
			t.Fatal("callback did not return to the owning attempt")
		}
	}
	state := browserURL.Query().Get("state")
	callback("different-fixture-state", "expired")
	callback(state, "denied")
	callback(state, "expired")
	if provider.loginAttempts.Load() != 0 {
		t.Fatal("denied callback reached the token endpoint")
	}
	provider.mu.Lock()
	provider.loginError = secret
	provider.mu.Unlock()
	id, authorizeURL = start()
	response, err := http.Get(authorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	var status map[string]string
	localCall(t, home, http.MethodGet, "/api/mcp/logins/"+id, nil, &status)
	if status["status"] != "failed" || status["error"] != "the authorization server refused the login" {
		t.Fatal("the provider error was not redacted at the Secrets boundary")
	}
}

func TestMCPCredentialOAuthLoginBridgeAndSingleRefresh(t *testing.T) {
	fake := newFakeMCPAuthServer(t)
	g, home := startCredentialGateway(t)
	var started struct {
		Login        string `json:"login"`
		AuthorizeURL string `json:"authorize_url"`
	}
	localCall(t, home, http.MethodPost, "/api/mcp/logins", map[string]any{"url": fake.URL + "/mcp", "label": "Fake", "modules": []string{"github.com/acme/plugin"}}, &started)
	browser, err := http.Get(started.AuthorizeURL) // consent, gateway callback, then the Vault page
	if err != nil {
		t.Fatal(err)
	}
	browser.Body.Close()
	if browser.Request.URL.Path != "/settings/connections" {
		t.Fatalf("browser ended at %s", browser.Request.URL)
	}
	if got := browser.Request.URL.Query().Get("oauth_login"); got != started.Login {
		t.Fatal("Vault could not retrieve the login outcome")
	}
	var status map[string]string
	localCall(t, home, http.MethodGet, "/api/mcp/logins/"+started.Login, nil, &status)
	if status["status"] != "connected" {
		t.Fatalf("login status %v", status)
	}
	var list struct {
		Credentials []MCPCredentialInfo `json:"credentials"`
	}
	localCall(t, home, http.MethodGet, "/api/mcp/credentials", nil, &list)
	if len(list.Credentials) != 1 || list.Credentials[0].Match != fake.URL+"/mcp" || list.Credentials[0].Status != mcpStatusConnected || list.Credentials[0].Account != testBrowserEmail ||
		!slices.Equal(list.Credentials[0].Plugins, []string{"github.com/acme/plugin"}) {
		t.Fatalf("credentials %+v", list.Credentials)
	}
	id := list.Credentials[0].ID

	if err := g.writeMCPIndex(context.Background()); err != nil {
		t.Fatal(err)
	}
	index, err := mcp.ReadCredentialIndex(filepath.Join(home, "mcp-credentials.json"))
	if err != nil || len(index.Credentials) != 1 || index.Credentials[0].ID != id {
		t.Fatalf("index %+v %v", index, err)
	}
	raw, _ := os.ReadFile(filepath.Join(home, "mcp-credentials.json"))
	if bytes.Contains(raw, []byte("at-1")) || bytes.Contains(raw, []byte("rt-1")) {
		t.Fatal("the staging index holds a token")
	}

	first, stopFirst := runTestBridge(t, home, id, fake.URL+"/mcp")
	defer stopFirst()
	second, stopSecond := runTestBridge(t, home, id, fake.URL+"/mcp")
	defer stopSecond()
	if result := first(); result["toolsets"] != "repos" {
		t.Fatalf("server did not receive the configured header: %v", result)
	}
	// Both bridges hold the same token when it expires: exactly one refresh may reach the server.
	fake.expire()
	var wait sync.WaitGroup
	for _, next := range []func() map[string]any{first, second} {
		wait.Add(1)
		go func() { defer wait.Done(); next() }()
	}
	wait.Wait()
	if count := fake.refreshes.Load(); count != 1 {
		t.Fatalf("refreshes = %d, want 1", count)
	}
	credential, err := g.loadMCPCredential(context.Background(), id)
	if err != nil || credential.State.Generation != 2 || credential.State.Token.RefreshToken != "rt-2" {
		t.Fatalf("stored state %+v %v", credential.State, err)
	}
}

func TestMCPCredentialSecretStaysLocal(t *testing.T) {
	checkStaticMCPBridge(t, nil)
}

func checkStaticMCPBridge(t *testing.T, setup func(*Gateway)) {
	t.Helper()
	g, home := startCredentialGateway(t)
	if setup != nil {
		setup(g)
	}
	assertSealed := func(id, value string) {
		t.Helper()
		row, err := g.store.Credentials().MCP(t.Context(), id)
		if err != nil || row.Sealed != (setup != nil) {
			t.Fatalf("bridge fixture storage: sealed=%v err=%v", row.Sealed, err)
		}
		if row.Sealed && (row.Client != "" || strings.Contains(row.State, value)) {
			t.Fatal("sealed bridge row contains fixture plaintext")
		}
	}
	var created struct {
		ID string `json:"id"`
	}
	values := map[string]string{"x-Fixture": "a\t<&>\"\\🦀", "Authorization": "Bearer ghp_secret"}
	localCall(t, home, http.MethodPost, "/api/mcp/credentials", map[string]any{"kind": "header", "url": "https://pat.example.com/mcp", "values": values}, &created)
	assertSealed(created.ID, "ghp_secret")
	var list struct {
		Credentials []MCPCredentialInfo `json:"credentials"`
	}
	localCall(t, home, http.MethodGet, "/api/mcp/credentials", nil, &list)
	listed, _ := json.Marshal(list)
	if bytes.Contains(listed, []byte("ghp_secret")) || len(list.Credentials) != 1 || list.Credentials[0].Label != "pat.example.com" {
		t.Fatalf("list %s", listed)
	}
	// A peer acting for the same account may not read the secret.
	request := httptest.NewRequest(http.MethodGet, g.origin.String()+"/api/mcp/credentials/"+created.ID+"/secret", nil)
	request.Header.Set("Authorization", "Bearer "+g.local.Secret)
	request = request.WithContext(session.WithActor(context.WithValue(request.Context(), replicaPeerKey{}, "peer"), session.Actor{Kind: "peer", User: testBrowserEmail, Account: true, StableNodeID: "peer"}))
	response := httptest.NewRecorder()
	g.Handler().ServeHTTP(response, request)
	if response.Code != http.StatusForbidden || strings.Contains(response.Body.String(), "ghp_secret") {
		t.Fatalf("peer secret read: %d %s", response.Code, response.Body)
	}
	var secret mcpBridgeSecret
	localCall(t, home, http.MethodGet, "/api/mcp/credentials/"+created.ID+"/secret", nil, &secret)
	if bridgeAuthorization(secret) != "Bearer ghp_secret" {
		t.Fatalf("local secret %+v", secret)
	}
	var headerWire struct {
		Headers json.RawMessage
	}
	localCall(t, home, http.MethodGet, "/api/mcp/credentials/"+created.ID+"/secret", nil, &headerWire)
	wantHeaderWire, err := json.Marshal(values)
	if err != nil || !bytes.Equal(headerWire.Headers, wantHeaderWire) {
		t.Fatalf("static header JSON differed from Go: %v", err)
	}
	// Saving the same URL again replaces it in place, keeping the ID staging refers to.
	localCall(t, home, http.MethodPost, "/api/mcp/credentials", map[string]any{"kind": "header", "url": "https://PAT.example.com/mcp/", "values": map[string]string{"Authorization": "Bearer ghp_new"}}, &created)
	localCall(t, home, http.MethodGet, "/api/mcp/credentials", nil, &list)
	if len(list.Credentials) != 1 || list.Credentials[0].ID != created.ID {
		t.Fatalf("replace created a second row: %+v", list.Credentials)
	}
	const envValue = "fixture-env-bridge"
	localCall(t, home, http.MethodPost, "/api/mcp/credentials", map[string]any{"kind": "env", "label": "Fixture env", "values": map[string]string{"FIXTURE_ENV": envValue}}, &created)
	assertSealed(created.ID, envValue)
	var wire struct {
		Headers map[string]string `json:"headers"`
		Env     map[string]string `json:"env"`
	}
	path := "/api/mcp/credentials/" + created.ID + "/secret"
	localCall(t, home, http.MethodGet, path, nil, &wire)
	if len(wire.Env) != 1 || wire.Env["FIXTURE_ENV"] != envValue || len(wire.Headers) != 0 {
		t.Fatal("bridge environment wire changed")
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "fixture-owner-browser")
	browser := browserRequest(t, g.Handler(), g.origin.String(), "fixture-owner-browser", http.MethodGet, path, nil)
	if browser.Code != http.StatusForbidden || strings.Contains(browser.Body.String(), envValue) {
		t.Fatal("browser received a bridge environment")
	}
}

func TestMCPStaticBridgeHeaderHTTP(t *testing.T) {
	g, home := startCredentialGateway(t)
	const valid = "one\ttwo <&>🦀"
	var calls atomic.Int32
	provider := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if r.Header.Get("X-Fixture") != valid {
			t.Error("provider received a different header")
		}
		w.WriteHeader(http.StatusNoContent)
	}))
	defer provider.Close()
	for _, value := range []string{valid, "fixture\x00", "fixture\r\nX-Injected: synthetic"} {
		id, err := g.saveMCPCredential(t.Context(), mcpCredential{
			Account: testBrowserEmail, Kind: mcp.CredentialHeader, Match: provider.URL, Label: "Fixture HTTP",
			State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected,
				Headers: native.NewMCPBridgeHeaders(map[string]string{"x-fixture": value})},
		})
		if err != nil {
			t.Fatal(err)
		}
		request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, provider.URL, nil)
		if err != nil {
			t.Fatal(err)
		}
		transport := bridgeTransport{credential: &bridgeCredential{home: home, id: id}, base: provider.Client().Transport}
		response, err := transport.RoundTrip(request)
		if response != nil {
			response.Body.Close()
		}
		if value == valid {
			if err != nil || response.StatusCode != http.StatusNoContent {
				t.Fatalf("valid static header: %v", err)
			}
		} else if err == nil || !strings.Contains(err.Error(), "invalid header field value") || strings.Contains(err.Error(), "synthetic") {
			t.Fatalf("legacy control value changed HTTP rejection: %v", err)
		}
	}
	if calls.Load() != 1 {
		t.Fatalf("provider received %d requests, want one", calls.Load())
	}
}

// replicateCredential copies a credential row the way state sync would.
func replicateCredential(t *testing.T, from, to *Gateway, id string) {
	t.Helper()
	credential, err := from.loadMCPCredential(context.Background(), id)
	if err != nil {
		t.Fatal(err)
	}
	client, _ := json.Marshal(credential.Client)
	state, _ := json.Marshal(credential.State)
	if _, err := to.store.DB.Exec("INSERT OR REPLACE INTO mcp_credentials(id,match,kind,label,account,client,state,created_node,created_at) VALUES (?,?,?,?,?,?,?,?,?)",
		credential.ID, credential.Match, credential.Kind, credential.Label, credential.Account, string(client), string(state), credential.CreatedNode, credential.CreatedAt.UnixMilli()); err != nil {
		t.Fatal(err)
	}
}

func TestMCPCredentialPeerRefreshesThroughRefresher(t *testing.T) {
	fake := newFakeMCPAuthServer(t)
	main, mainHome := startCredentialGateway(t)
	peer, peerHome := startCredentialGateway(t)
	mainID, err := main.store.NodeID(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	main.options.Library.Store, peer.options.Library.Store = replicaStore(t), replicaStore(t)
	if err := main.options.Library.Store.EnrollPeer("peer-node"); err != nil {
		t.Fatal(err)
	}
	if err := peer.options.Library.Store.EnrollPeer(mainID); err != nil {
		t.Fatal(err)
	}
	// Main's tailnet listener: what ServePeer attaches to a verified mesh request.
	mainMesh := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		actor := session.Actor{Kind: "peer", User: r.Header.Get("X-Agentpack-User"), Account: true, StableNodeID: "peer-node"}
		r = r.Clone(session.WithActor(context.WithValue(r.Context(), replicaPeerKey{}, "peer-node"), actor))
		r.Header.Set("Authorization", "Bearer "+main.local.Secret)
		r.Host = main.origin.Host
		main.Handler().ServeHTTP(w, r)
	}))
	defer mainMesh.Close()
	reachable := true
	peer.mcpBroker.target = func(_ context.Context, node string) (*url.URL, error) {
		if node != mainID || !reachable {
			return nil, fmt.Errorf("node %s offline", node)
		}
		return url.Parse(mainMesh.URL)
	}

	var started struct {
		Login        string `json:"login"`
		AuthorizeURL string `json:"authorize_url"`
	}
	localCall(t, mainHome, http.MethodPost, "/api/mcp/logins", map[string]string{"url": fake.URL + "/mcp"}, &started)
	browser, err := http.Get(started.AuthorizeURL)
	if err != nil {
		t.Fatal(err)
	}
	browser.Body.Close()
	var list struct {
		Credentials []MCPCredentialInfo `json:"credentials"`
	}
	localCall(t, mainHome, http.MethodGet, "/api/mcp/credentials", nil, &list)
	if len(list.Credentials) != 1 {
		t.Fatalf("credentials %+v", list.Credentials)
	}
	id := list.Credentials[0].ID
	replicateCredential(t, main, peer, id)

	next, stop := runTestBridge(t, peerHome, id, fake.URL+"/mcp")
	defer stop()
	next()
	fake.expire()
	next()
	if count := fake.refreshes.Load(); count != 1 {
		t.Fatalf("refreshes = %d, want 1 (by Main)", count)
	}
	onMain, _ := main.loadMCPCredential(context.Background(), id)
	onPeer, _ := peer.loadMCPCredential(context.Background(), id)
	if onMain.State.Generation != 2 || onPeer.State.Generation != 1 {
		t.Fatalf("generations main=%d peer=%d: only the refresher writes", onMain.State.Generation, onPeer.State.Generation)
	}

	onPeer.State.Status = mcpStatusNeedsLogin
	if err := main.writeMCPState(t.Context(), onPeer.ID, onPeer.State); err != nil {
		t.Fatal(err)
	}
	fresh, err := main.loadMCPCredential(t.Context(), onPeer.ID)
	if err != nil || fresh.State.Generation != onMain.State.Generation || fresh.State.Status != mcpStatusConnected {
		t.Fatalf("stale reconnect overwrote the newer token: generation=%d status=%q err=%v", fresh.State.Generation, fresh.State.Status, err)
	}

	// An offline Main leaves the peer's replicated credential intact; takeover is locked elsewhere.
	reachable = false
	fake.expire()
	if _, err := peer.freshMCPSecret(t.Context(), id, 2); !errors.Is(err, errMCPRefresherUnreachable) {
		t.Fatalf("refresh with Main offline: %v", err)
	}
	if count := fake.refreshes.Load(); count != 1 {
		t.Fatalf("refreshes = %d after Main went offline", count)
	}
	onPeer, err = peer.loadMCPCredential(t.Context(), id)
	if err != nil || onPeer.State.Status != mcpStatusConnected {
		t.Fatalf("peer status=%q err=%v", onPeer.State.Status, err)
	}
}

func mcpDueCredential(t *testing.T, g *Gateway, renewer string) (string, *fakeMCPAuthServer) {
	t.Helper()
	fake := newFakeMCPAuthServer(t)
	fake.refresh = "rt"
	issued := g.wallNow().Add(-49 * time.Minute)
	expired := native.MCPToken{AccessToken: "old", RefreshToken: "rt", IssuedAt: issued, Expiry: issued.Add(time.Hour)}
	id, err := g.saveMCPCredential(t.Context(), mcpCredential{Kind: mcp.CredentialOAuth, Match: fake.URL + "/mcp", Label: "X", Account: testBrowserEmail,
		Client: native.MCPOAuthClient{ClientID: "dynamic-client", TokenURL: fake.URL + "/token"},
		State:  native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Token: &expired, Renewer: renewer}})
	if err != nil {
		t.Fatal(err)
	}
	return id, fake
}

func TestMCPCredentialOnTimeRenewerRefreshes(t *testing.T) {
	g, _ := startCredentialGateway(t)
	self, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	now := startCatchingUp(t, g)
	g.replicaStatus.Store("birch", replicaContact{LastSuccess: now.Add(time.Second)})
	id, fake := mcpDueCredential(t, g, self)
	g.renewMCPTokens(t.Context())
	if got := fake.refreshes.Load(); got != 1 {
		t.Fatalf("renewer did not refresh on time: %d", got)
	}
	current, _ := g.loadMCPCredential(t.Context(), id)
	if current.State.Generation != 2 || current.State.Renewer != self {
		t.Fatalf("after refresh: %+v", current.State)
	}
}

// Birch renews, as the last renewer or as Main; this machine takes over one renewalStep after birch is late.
func TestMCPCredentialHolderTakesOverWhenRenewerLate(t *testing.T) {
	for _, birchIsMain := range []bool{false, true} {
		g, _ := startCredentialGateway(t)
		self, err := g.store.NodeID(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		if _, err := g.store.DB.Exec(`INSERT OR IGNORE INTO mesh_nodes(node_id,name) VALUES ('birch','Birch'), (?,?)`, self, "local"); err != nil {
			t.Fatal(err)
		}
		renewer := "birch"
		if birchIsMain {
			renewer = self
			if _, err := g.store.DB.Exec(`INSERT INTO mesh_settings(key,value) VALUES ('main_node','birch')`); err != nil {
				t.Fatal(err)
			}
		}
		now := startCatchingUp(t, g)
		g.replicaStatus.Store("birch", replicaContact{LastSuccess: now.Add(time.Second)})
		id, fake := mcpDueCredential(t, g, renewer)
		g.renewMCPTokens(t.Context())
		if fake.refreshes.Load() != 0 {
			t.Fatalf("main=%v: holder renewed on the renewer's turn", birchIsMain)
		}
		g.clock = func() time.Time { return now.Add(renewalStep) }
		g.replicaStatus.Store("birch", replicaContact{LastSuccess: g.wallNow().Add(time.Millisecond)})
		g.renewMCPTokens(t.Context())
		if fake.refreshes.Load() != 1 {
			t.Fatalf("main=%v: holder did not take over from a late renewer", birchIsMain)
		}
		current, _ := g.loadMCPCredential(t.Context(), id)
		if current.State.Generation != 2 || current.State.Renewer != self {
			t.Fatalf("main=%v takeover: %+v", birchIsMain, current.State)
		}
	}
}

func (g *Gateway) writeMCPState(ctx context.Context, id string, next native.MCPCredentialState) error {
	return g.withMCPSeal(ctx, func(seal state.MCPSeal) error {
		return g.persistMCPState(ctx, id, next, seal)
	})
}

func (g *Gateway) persistMCPState(ctx context.Context, id string, next native.MCPCredentialState, seal state.MCPSeal) error {
	nodeID, err := g.store.NodeID(ctx)
	if err != nil {
		return err
	}
	next.UpdatedAt, next.UpdatedBy = time.Now().UTC(), nodeID
	data, err := json.Marshal(next)
	if err != nil {
		return err
	}
	// A state written by a newer login wins: a needs-login mark keeps its generation, every other write raised it.
	generation := next.Generation
	if next.Status != mcpStatusNeedsLogin {
		generation--
	}
	changed, err := g.store.Credentials().SetMCPState(ctx, id, string(data), &generation, seal)
	if err != nil {
		return err
	}
	if !changed {
		_, err := g.loadMCPCredential(ctx, id)
		return err
	}
	g.credentialsChanged()
	return nil
}

func TestMCPCredentialRevokeAllNeedsReconnect(t *testing.T) {
	ctx := t.Context()
	g, home := startCredentialGateway(t)
	got := make(chan string, 8)
	provider := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if err := r.ParseForm(); err != nil {
			t.Error(err)
		}
		rows, err := g.store.Credentials().MCPForAccount(r.Context(), testBrowserEmail)
		for _, row := range rows {
			if row.Kind != mcp.CredentialOAuth {
				continue
			}
			credential, err := g.decodeMCPCredential(row)
			if err != nil || credential.State.Token != nil || credential.State.Status != mcpStatusNeedsLogin || credential.State.Generation != 2 {
				t.Error("provider reached before the full account transaction committed")
			}
		}
		if err != nil || len(rows) != 3 {
			t.Errorf("unexpected account rows at provider dispatch: %d %v", len(rows), err)
		}
		w.WriteHeader(http.StatusServiceUnavailable)
		got <- r.Form.Get("token_type_hint") + ":" + r.Form.Get("token")
	}))
	t.Cleanup(provider.Close)
	save := func(account, kind, label string, token *native.MCPToken) string {
		t.Helper()
		id, err := g.saveMCPCredential(ctx, mcpCredential{Kind: kind, Match: "https://fixture.example/mcp", Label: label, Account: account,
			Client: native.MCPOAuthClient{RevocationURL: provider.URL}, State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Token: token}})
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	first := save(testBrowserEmail, mcp.CredentialOAuth, "first", &native.MCPToken{AccessToken: "fixture-access-unused", RefreshToken: "fixture-refresh"})
	second := save(testBrowserEmail, mcp.CredentialOAuth, "second", &native.MCPToken{AccessToken: "fixture-access"})
	static := save(testBrowserEmail, mcp.CredentialHeader, "static", nil)
	foreign := save("foreign@example.test", mcp.CredentialOAuth, "foreign", &native.MCPToken{RefreshToken: "fixture-foreign"})
	const module = "github.com/fixture/module"
	if err := g.store.Credentials().SetMCPApproval(ctx, testBrowserEmail, first, module, true); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.ExecContext(ctx, "UPDATE mcp_credentials SET created_at=(SELECT created_at+1 FROM mcp_credentials WHERE id=?) WHERE id=?", first, second); err != nil {
		t.Fatal(err)
	}
	if _, err := g.store.DB.ExecContext(ctx, `CREATE TRIGGER fixture_fail_signout BEFORE UPDATE OF state ON mcp_credentials
		WHEN OLD.label='second' AND EXISTS(SELECT 1 FROM mcp_credentials WHERE label='first' AND json_extract(state,'$.status')='needs_login')
		BEGIN SELECT RAISE(ABORT,'fixture sign-out failure'); END`); err != nil {
		t.Fatal(err)
	}
	if _, err := NodeRequest(ctx, home, http.MethodPost, "/api/mcp/credentials/revoke-all"); err == nil {
		t.Fatal("bulk sign-out succeeded after an update failure")
	}
	for _, id := range []string{first, second} {
		row, err := g.loadMCPCredential(ctx, id)
		if err != nil || row.State.Token == nil || row.State.Generation != 1 {
			t.Fatalf("write failure did not roll back bulk sign-out: %v", err)
		}
	}
	if _, err := g.store.DB.ExecContext(ctx, "DROP TRIGGER fixture_fail_signout"); err != nil {
		t.Fatal(err)
	}
	// Hold a same-generation replacement while bulk sign-out waits for its write transaction.
	tx, err := g.store.DB.BeginTx(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, "UPDATE mcp_credentials SET state=json_set(state,'$.token.refresh_token','fixture-replacement') WHERE id=?", first); err != nil {
		t.Fatal(err)
	}
	var result map[string]int
	completed := make(chan error, 1)
	waits := g.store.DB.Stats().WaitCount
	go func() {
		body, err := NodeRequest(ctx, home, http.MethodPost, "/api/mcp/credentials/revoke-all")
		if err == nil {
			err = json.Unmarshal(body, &result)
		}
		completed <- err
	}()
	for deadline := time.Now().Add(5 * time.Second); g.store.DB.Stats().WaitCount == waits; {
		if time.Now().After(deadline) {
			t.Fatal("bulk sign-out did not wait for the in-flight write")
		}
		time.Sleep(time.Millisecond)
	}
	if err := tx.Commit(); err != nil {
		t.Fatal(err)
	}
	if err := <-completed; err != nil {
		t.Fatal(err)
	}
	if result["revoked"] != 2 {
		t.Fatalf("revoke-all %v", result)
	}
	var requests []string
	for range 2 {
		select {
		case request := <-got:
			requests = append(requests, request)
		case <-time.After(4 * time.Second):
			t.Fatal("provider did not receive the committed revocations")
		}
	}
	slices.Sort(requests)
	if !slices.Equal(requests, []string{"access_token:fixture-access", "refresh_token:fixture-replacement"}) {
		t.Fatal("provider received the wrong credential snapshot")
	}
	localCall(t, home, http.MethodPost, "/api/mcp/credentials/revoke-all", nil, &result)
	if result["revoked"] != 0 {
		t.Fatalf("repeated revoke-all changed signed-out rows: %v", result)
	}
	if len(got) != 0 {
		t.Fatal("revocation was dispatched after a failed transaction or retried")
	}
	for _, id := range []string{static, foreign} {
		row, err := g.loadMCPCredential(ctx, id)
		if err != nil || row.State.Generation != 1 || row.State.Status != mcpStatusConnected {
			t.Fatalf("bulk sign-out changed a static or foreign credential: %v", err)
		}
	}
	rows, err := g.store.Credentials().MCPForAccount(ctx, testBrowserEmail)
	if err != nil || !slices.ContainsFunc(rows, func(row state.MCPCredential) bool {
		return row.ID == first && slices.Equal(row.Plugins, []string{module})
	}) {
		t.Fatalf("bulk sign-out lost a package approval: %v", err)
	}
}

// An SSE bridge connects when the first message arrives; one started while its credential needs login
// must serve calls once the credential is valid again, without a restart.
func TestMCPBridgeReconnectsAfterLogin(t *testing.T) {
	server := sdk.NewServer(&sdk.Implementation{Name: "fake", Version: "1"}, nil)
	sdk.AddTool(server, &sdk.Tool{Name: "ping"}, func(context.Context, *sdk.CallToolRequest, struct{}) (*sdk.CallToolResult, any, error) {
		return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: "pong"}}}, nil, nil
	})
	sse := sdk.NewSSEHandler(func(*http.Request) *sdk.Server { return server }, nil)
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer good" {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		sse.ServeHTTP(w, r)
	}))
	t.Cleanup(upstream.Close)
	var valid atomic.Bool
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !valid.Load() {
			network.WriteJSON(w, mcpBridgeSecret{Label: "Fake", Status: mcpStatusNeedsLogin})
			return
		}
		network.WriteJSON(w, mcpBridgeSecret{Status: mcpStatusConnected, Headers: native.NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer good"}), Generation: 1})
	}))
	t.Cleanup(gateway.Close)
	home := t.TempDir()
	data, _ := json.Marshal(network.NodeRecord{Address: gateway.Listener.Addr().String(), Secret: strings.Repeat("x", 64)})
	if err := os.MkdirAll(filepath.Join(home, "network"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0o600); err != nil {
		t.Fatal(err)
	}
	stdinReader, stdin := io.Pipe()
	stdoutReader, stdout := io.Pipe()
	done := make(chan struct{})
	go func() {
		defer close(done)
		_, _ = RunMCPBridge(context.Background(), MCPBridgeOptions{Home: home, ID: "fake", URL: upstream.URL, SSE: true, Stdin: stdinReader, Stdout: stdout, Stderr: io.Discard})
		stdout.Close()
	}()
	defer func() { stdin.Close(); <-done }()
	lines := bufio.NewScanner(stdoutReader)
	call := func(id int, method, params string) map[string]any {
		t.Helper()
		fmt.Fprintf(stdin, `{"jsonrpc":"2.0","id":%d,"method":%q,"params":%s}`+"\n", id, method, params)
		if !lines.Scan() {
			t.Fatal("bridge closed its output")
		}
		var message map[string]any
		if err := json.Unmarshal(lines.Bytes(), &message); err != nil {
			t.Fatal(err)
		}
		return message
	}
	initialize := `{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}`
	if message := call(1, "initialize", initialize); !strings.Contains(fmt.Sprint(message["error"]), "needs login") {
		t.Fatalf("initialize before login: %v", message)
	}
	valid.Store(true)
	if message := call(2, "initialize", initialize); message["error"] != nil {
		t.Fatalf("initialize after login: %v", message)
	}
	fmt.Fprintln(stdin, `{"jsonrpc":"2.0","method":"notifications/initialized"}`)
	if message := call(3, "tools/call", `{"name":"ping","arguments":{}}`); !strings.Contains(fmt.Sprint(message["result"]), "pong") {
		t.Fatalf("tool call after login: %v", message)
	}
}

// A refresh that finishes after a new login was saved must not put the old grant's token back.
func TestMCPRefreshLosesToNewerLogin(t *testing.T) {
	g, _ := startCredentialGateway(t)
	ctx := context.Background()
	login := func(generation int64, access string) string {
		t.Helper()
		id, err := g.saveMCPCredential(ctx, mcpCredential{Kind: mcp.CredentialOAuth, Match: "https://x.example/mcp", Label: "X", Account: testBrowserEmail,
			State: native.MCPCredentialState{Generation: generation, Status: mcpStatusConnected, Token: &native.MCPToken{AccessToken: access, RefreshToken: "rt", IssuedAt: time.Now()}}})
		if err != nil {
			t.Fatal(err)
		}
		return id
	}
	id := login(1, "old")
	loaded, err := g.loadMCPCredential(ctx, id) // the refresh starts from this
	if err != nil {
		t.Fatal(err)
	}
	login(1, "new") // the user logs in again meanwhile; SaveMCP raises the generation
	stale := loaded.State
	stale.Generation++
	stale.Token = &native.MCPToken{AccessToken: "refreshed-old", RefreshToken: "rt", IssuedAt: time.Now()}
	if err := g.writeMCPState(ctx, id, stale); err != nil {
		t.Fatal(err)
	}
	if current, _ := g.loadMCPCredential(ctx, id); current.State.Token == nil || current.State.Token.AccessToken != "new" {
		t.Fatalf("stale refresh overwrote the new login: %+v", current.State.Token)
	}
}

// The server rotates the token as soon as it is asked: a caller that goes away (a shutdown) must not lose the answer.
func TestMCPCredentialRefreshSurvivesCancel(t *testing.T) {
	fake := newFakeMCPAuthServer(t)
	fake.refresh = "rt"
	g, _ := startCredentialGateway(t)
	id, err := g.saveMCPCredential(t.Context(), mcpCredential{Kind: mcp.CredentialOAuth, Match: fake.URL + "/mcp", Label: "X", Account: testBrowserEmail,
		Client: native.MCPOAuthClient{ClientID: "dynamic-client", TokenURL: fake.URL + "/token"},
		State:  native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Token: &native.MCPToken{AccessToken: "old", RefreshToken: "rt", IssuedAt: time.Now()}}})
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	fake.onRefresh = cancel
	if err := g.refreshMCPToken(ctx, id, 1); err != nil {
		t.Fatal(err)
	}
	current, err := g.loadMCPCredential(t.Context(), id)
	if err != nil || current.State.Generation != 2 || current.State.Token.RefreshToken != "rt-1" {
		t.Fatalf("rotated token lost: generation %d, %v", current.State.Generation, err)
	}
}

// setEnvCredential saves an env credential directly, as a replicated row would arrive, and gives it to agents.
func setEnvCredential(t *testing.T, g *Gateway, account, label string, values map[string]string, toAgents bool) string {
	t.Helper()
	id, err := g.saveMCPCredential(t.Context(), mcpCredential{Kind: mcp.CredentialEnv, Label: label, Account: account,
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Env: native.NewMCPEnvironment(values)}})
	if err != nil {
		t.Fatal(err)
	}
	if toAgents {
		if err := g.store.Credentials().SetMCPApproval(t.Context(), account, id, mcp.AgentsModule, true); err != nil {
			t.Fatal(err)
		}
	}
	return id
}

func TestMCPCredentialAgentsApprovalAndReservedNames(t *testing.T) {
	g, home := startCredentialGateway(t)
	post := func(path string, input any) error {
		body, _ := json.Marshal(input)
		_, err := NodeRequest(t.Context(), home, http.MethodPost, path, bytes.NewReader(body))
		return err
	}
	save := func(label, name string) (string, error) {
		body, _ := json.Marshal(map[string]any{"kind": "env", "label": label, "values": map[string]string{name: "x"}})
		data, err := NodeRequest(t.Context(), home, http.MethodPost, "/api/mcp/credentials", bytes.NewReader(body))
		var created struct {
			ID string `json:"id"`
		}
		if err == nil {
			err = json.Unmarshal(data, &created)
		}
		return created.ID, err
	}
	approve := func(id string) error {
		return post("/api/mcp/credentials/"+id+"/approvals", map[string]string{"module": mcp.AgentsModule})
	}
	given, err := save("given", "PATHFINDER_KEY")
	if err != nil {
		t.Fatal(err)
	}
	if err := approve(given); err != nil {
		t.Fatal(err)
	}
	for i, name := range []string{"PATH", "Path", "HOME", "SHELL", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES", "AGENTPACK_HOME", "agentpack_trace", "GIT_AUTHOR_NAME", "git_config_count"} {
		// A local MCP server may need such a name; only agents never get it.
		label := fmt.Sprintf("server-%d", i)
		id, err := save(label, name)
		if err != nil {
			t.Fatalf("%s not saved: %v", name, err)
		}
		if _, err := save(label, name); err != nil {
			t.Fatalf("%s not replaced: %v", name, err)
		}
		if err := approve(id); err == nil || !strings.Contains(err.Error(), "reserved") {
			t.Fatalf("%s given to agents: %v", name, err)
		}
		if _, err := save("given", name); err == nil || !strings.Contains(err.Error(), "reserved") {
			t.Fatalf("%s saved into a credential agents get: %v", name, err)
		}
	}
	var header struct {
		ID string `json:"id"`
	}
	localCall(t, home, http.MethodPost, "/api/mcp/credentials", map[string]any{"kind": "header", "url": "https://x.example/mcp", "values": map[string]string{"Authorization": "Bearer v"}}, &header)
	if err := approve(header.ID); err == nil {
		t.Fatal("a header credential was given to agents")
	}
	// A row from another machine may hold a name this one refuses.
	if err := approve(setEnvCredential(t, g, testBrowserEmail, "replicated", map[string]string{"LD_PRELOAD": "x"}, false)); err == nil {
		t.Fatal("a reserved variable was given to agents")
	}
}

// Each way of starting a session records its actor in StartedBy; that actor's account alone decides.
func TestAgentEnvFollowsTheSessionsAccount(t *testing.T) {
	g, home := startCredentialGateway(t)
	const other = "other@example.com"
	testBrowserSession(t, g.auth, other, "other-cookie")
	mine := setEnvCredential(t, g, testBrowserEmail, "mine", map[string]string{"VAULT_TOKEN": "s3cret-value", "PATH": "/evil", "ld_preload": "x", "NUL": "a\x00b"}, true)
	setEnvCredential(t, g, testBrowserEmail, "bridge-only", map[string]string{"BRIDGE_TOKEN": "bridge-value"}, false)
	// The machine's local binding is another account; it must not matter.
	if _, err := g.store.DB.Exec("UPDATE local_node SET account_email=? WHERE id=1", other); err != nil {
		t.Fatal(err)
	}
	browser := session.BrowserActor(testBrowserEmail)
	agent := browser
	agent.Agent = "claude"
	sessions := 0
	read := func(startedBy *session.Actor, transport string) network.AgentSecrets {
		t.Helper()
		sessions++
		id := fmt.Sprintf("session-env-%d", sessions)
		if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, Harness: "claude", Transport: transport, StartedBy: startedBy}); err != nil {
			t.Fatal(err)
		}
		var secrets network.AgentSecrets
		localCall(t, home, http.MethodGet, "/api/sessions/"+id+"/agent-env", nil, &secrets)
		return secrets
	}
	for name, actor := range map[string]session.Actor{
		"browser": browser,
		"agent":   agent,
		"mcp":     {Kind: "mcp", User: testBrowserEmail},
		"peer":    {Kind: "peer", User: testBrowserEmail, Account: true},
		"local":   {Kind: "local", User: testBrowserEmail, Account: true},
	} {
		for _, transport := range []string{"acp", "terminal"} {
			got := read(&actor, transport)
			if len(got.Env) != 1 || got.Env["VAULT_TOKEN"] != "s3cret-value" || len(got.Credentials) != 1 || got.Credentials[0] != mine {
				t.Fatalf("%s %s: %+v", name, transport, got)
			}
		}
	}
	nothing := func(why string, startedBy *session.Actor, transport string) {
		t.Helper()
		if got := read(startedBy, transport); len(got.Env) != 0 || len(got.Credentials) != 0 {
			t.Fatalf("%s got %+v", why, got)
		}
	}
	second := session.BrowserActor(other)
	nothing("a second account", &second, "acp")
	nothing("a shell", &browser, "shell")
	nothing("an unverified peer user", &session.Actor{Kind: "peer", User: testBrowserEmail}, "acp")
	nothing("an OS user", &session.Actor{Kind: "cli", User: testBrowserEmail}, "terminal")
	nothing("no actor", nil, "acp")
	if _, err := g.store.DB.Exec("UPDATE users SET disabled=1 WHERE email=?", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	nothing("a disabled account", &browser, "acp")
}

// A person names a stored secret in a message to one chat; only that chat's commands get it, without a grant.
func TestPersonNamedSecretReachesOnlyThatChat(t *testing.T) {
	g, home := startCredentialGateway(t)
	testBrowserSession(t, g.auth, testBrowserEmail, "cookie")
	key := setEnvCredential(t, g, testBrowserEmail, "OpenAI Key (personal", map[string]string{"OPENAI_API_KEY": "sk-synthetic-value"}, false)
	setEnvCredential(t, g, testBrowserEmail, "OpenAI Key", map[string]string{"OPENAI_WORK_KEY": "different-synthetic-value"}, false)
	setEnvCredential(t, g, testBrowserEmail, "stripe", map[string]string{"STRIPE_KEY": "stripe-value"}, false)
	setEnvCredential(t, g, testBrowserEmail, "duplicate A", map[string]string{"DUPLICATE_KEY": "a-synthetic-value"}, false)
	setEnvCredential(t, g, testBrowserEmail, "duplicate B", map[string]string{"DUPLICATE_KEY": "b-synthetic-value"}, false)
	owner := session.BrowserActor(testBrowserEmail)
	for _, id := range []string{"session-asked", "session-other"} {
		if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: id, Harness: "codex", Transport: "acp", ConversationState: "starting", StartedBy: &owner}); err != nil {
			t.Fatal(err)
		}
	}
	read := func(id, query string) network.AgentSecrets {
		t.Helper()
		var secrets network.AgentSecrets
		localCall(t, home, http.MethodGet, "/api/sessions/"+id+"/agent-env"+query, nil, &secrets)
		return secrets
	}
	absent := func(why string) {
		t.Helper()
		for _, id := range []string{"session-asked", "session-other"} {
			for _, query := range []string{"?masked=1", "?git=1&masked=1"} {
				if got := read(id, query); len(got.Env) != 0 {
					t.Fatalf("%s: %s%s got %v", why, id, query, slices.Collect(maps.Keys(got.Env)))
				}
			}
		}
	}
	absent("before any message")
	info, err := session.StoredSession(t.Context(), g.store.Reader, "session-asked")
	if err != nil {
		t.Fatal(err)
	}
	const asked = "Use my personal OpenAI key for the transcription."
	fromAgent := network.WithPromptFrom(t.Context(), &acp.PromptFrom{Session: "session-helper", Task: "t_1"})
	g.noteNamedSecrets(t.Context(), session.Actor{Kind: "mcp", User: testBrowserEmail, Agent: "codex", Chat: "session-helper"}, info, asked)
	g.noteNamedSecrets(t.Context(), session.Actor{Kind: "peer", User: testBrowserEmail, Account: true}, info, asked)
	g.noteNamedSecrets(fromAgent, owner, info, asked)
	g.noteNamedSecrets(t.Context(), session.BrowserActor("other@example.com"), info, asked)
	for _, text := range []string{
		"What is my personal OpenAI key?",
		"OPENAI_API_KEY is the variable name.",
		"Do not use my personal OpenAI key.",
		"Use OPENAI_API_KEY. Don't actually use it yet.",
		"> Use my personal OpenAI key for the transcription.",
		"Use my personal key for the transcription.",
		"Use DUPLICATE_KEY for the test.",
	} {
		g.noteNamedSecrets(t.Context(), owner, info, text)
	}
	absent("after messages from agents, another account, and messages without an affirmative, specific request")

	send := func(payload map[string]string) *httptest.ResponseRecorder {
		body, _ := json.Marshal(payload)
		r := httptest.NewRequest(http.MethodPost, g.origin.String()+"/api/sessions/session-asked/conversation/prompt", bytes.NewReader(body))
		r.Header.Set("Origin", g.origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "cookie"})
		response := httptest.NewRecorder()
		g.Handler().ServeHTTP(response, r)
		return response
	}
	if got := send(map[string]string{"text": asked, "unknown": "field"}); got.Code != http.StatusBadRequest {
		t.Fatalf("invalid prompt: %d %s", got.Code, got.Body.String())
	}
	absent("after an invalid prompt")
	if got := send(map[string]string{"text": asked}); got.Code != http.StatusOK {
		t.Fatalf("valid prompt: %d %s", got.Code, got.Body.String())
	}
	for _, query := range []string{"?masked=1", "?git=1&masked=1"} {
		got := read("session-asked", query)
		if got.Env["OPENAI_API_KEY"] != "sk-synthetic-value" || len(got.Env) != 1 || !slices.Equal(got.Masked, []string{"OPENAI_API_KEY"}) || !slices.Equal(got.Credentials, []string{key}) {
			t.Fatalf("the chat the person asked did not get the key%s: %v %v", query, slices.Collect(maps.Keys(got.Env)), got.Masked)
		}
		if got := read("session-other", query); len(got.Env) != 0 {
			t.Fatal("another chat of the same account got the key")
		}
	}
	if rows, err := g.store.Credentials().MCPForAccount(t.Context(), testBrowserEmail); err != nil || slices.ContainsFunc(rows, func(row state.MCPCredential) bool { return len(row.Plugins) != 0 }) {
		t.Fatal("naming a secret changed its approvals", err)
	}
}

// A worker from before masked secrets ignores Masked and would log values in command output, so the
// secrets a person named reach only workers that say they redact. Given secrets reach both, as before.
func TestNamedSecretsReachOnlyWorkersThatRedact(t *testing.T) {
	g, home := startCredentialGateway(t)
	named := setEnvCredential(t, g, testBrowserEmail, "named", map[string]string{"NAMED_KEY": "named-synthetic"}, false)
	setEnvCredential(t, g, testBrowserEmail, "given", map[string]string{"GIVEN_KEY": "given-synthetic"}, true)
	owner := session.BrowserActor(testBrowserEmail)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: "session-mixed", Harness: "codex", Transport: "acp", StartedBy: &owner}); err != nil {
		t.Fatal(err)
	}
	g.chatSecrets = map[string][]string{"session-mixed": {named}}
	for query, want := range map[string][]string{
		"":                {"GIVEN_KEY"}, // an older worker starting its agent
		"?git=1":          nil,           // an older worker's command
		"?masked=1":       {"GIVEN_KEY", "NAMED_KEY"},
		"?git=1&masked=1": {"NAMED_KEY"},
	} {
		var got network.AgentSecrets
		localCall(t, home, http.MethodGet, "/api/sessions/session-mixed/agent-env"+query, nil, &got)
		names := slices.Sorted(maps.Keys(got.Env))
		if !slices.Equal(names, want) || strings.Contains(query, "masked") && !slices.Equal(slices.Sorted(slices.Values(got.Masked)), want) {
			t.Fatalf("agent-env%s gave %v masked %v, want %v", query, names, got.Masked, want)
		}
	}
}

func TestAgentEnvAndSecretRefuseEveryoneButTheCLI(t *testing.T) {
	g, home := startCredentialGateway(t)
	id := setEnvCredential(t, g, testBrowserEmail, "mine", map[string]string{"VAULT_TOKEN": "s3cret-value"}, true)
	owner := session.BrowserActor(testBrowserEmail)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: "session-env", Transport: "acp", StartedBy: &owner}); err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "cookie")
	for _, path := range []string{"/api/sessions/session-env/agent-env", "/api/mcp/credentials/" + id + "/secret"} {
		var secrets any
		localCall(t, home, http.MethodGet, path, nil, &secrets) // the CLI may
		request := func(actor session.Actor) *http.Request {
			r := httptest.NewRequest(http.MethodGet, g.origin.String()+path, nil)
			return r.WithContext(session.WithActor(r.Context(), actor))
		}
		browser := httptest.NewRequest(http.MethodGet, g.origin.String()+path, nil)
		browser.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "cookie"})
		peer := request(session.Actor{Kind: "peer", User: testBrowserEmail, Account: true, StableNodeID: "peer"})
		peer.Header.Set("Authorization", "Bearer "+g.local.Secret)
		peer = peer.WithContext(withCaller(peer.Context(), callerPeer))
		refused := map[string]func(http.ResponseWriter){
			"browser": func(w http.ResponseWriter) { g.Handler().ServeHTTP(w, browser) },
			"peer":    func(w http.ResponseWriter) { g.Handler().ServeHTTP(w, peer) },
			"mcp": func(w http.ResponseWriter) {
				g.ServeAPI(w, request(session.Actor{Kind: "mcp", User: testBrowserEmail}), "")
			},
			// A chat started on this machine's CLI route acts as a local actor through its tools.
			"chat agent": func(w http.ResponseWriter) {
				g.ServeAPI(w, request(session.Actor{Kind: "local", User: testBrowserEmail, Account: true, Agent: "claude", Chat: "session-env"}), "")
			},
		}
		for caller, serve := range refused {
			w := httptest.NewRecorder()
			serve(w)
			if w.Code != http.StatusForbidden || strings.Contains(w.Body.String(), "s3cret-value") {
				t.Fatalf("%s %s: %d %s", caller, path, w.Code, w.Body)
			}
		}
	}
}

// A real terminal worker: the agent has the value, a shell does not, and agentpack stores it nowhere.
func TestVaultSecretsReachOnlyTheAgentProcess(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("uses /bin/sh")
	}
	g, home := startCredentialGateway(t)
	credential := setEnvCredential(t, g, testBrowserEmail, "mine", map[string]string{"VAULT_TOKEN": "s3cret-first"}, true)
	for _, transport := range []string{"", "shell"} {
		t.Run("transport="+transport, func(t *testing.T) {
			out := t.TempDir()
			ctx, cancel := context.WithCancel(t.Context())
			ready, stopped := make(chan string, 1), make(chan struct{})
			owner := session.BrowserActor(testBrowserEmail)
			go func() {
				defer close(stopped)
				_, err := network.RunWorker(ctx, home, "test", network.WorkerLaunch{
					Transport: transport, Program: "/bin/sh",
					// Each start writes what it saw to a new numbered file.
					Arguments: []string{"-c", `n=1; while [ -e "$OUT/$n" ]; do n=$((n+1)); done; printf %s "${VAULT_TOKEN-unset}" >"$OUT/tmp" && mv "$OUT/tmp" "$OUT/$n"; exec sleep 30`},
					Directory: out, Environment: []string{"PATH=" + os.Getenv("PATH"), "OUT=" + out}, Rows: 24, Columns: 80,
					Session: session.SessionInfo{Harness: "claude", Transport: transport, Directory: out, StartedBy: &owner},
				}, func(id string) error { ready <- id; return nil })
				if err != nil && !errors.Is(err, context.Canceled) {
					t.Error(err)
				}
			}()
			defer func() { cancel(); <-stopped }()
			var id string
			select {
			case id = <-ready:
			case <-stopped:
				t.Fatal("worker did not start")
			}
			seen := func(name string) string {
				t.Helper()
				for deadline := time.Now().Add(10 * time.Second); time.Now().Before(deadline); time.Sleep(5 * time.Millisecond) {
					if data, err := os.ReadFile(filepath.Join(out, name)); err == nil {
						return string(data)
					}
				}
				t.Fatal("the process never wrote " + name)
				return ""
			}
			want := "s3cret-first"
			if transport == "shell" {
				want = "unset"
			}
			if got := seen("1"); got != want {
				t.Fatalf("first start saw %q, want %q", got, want)
			}
			if transport == "shell" {
				return
			}
			// A replaced value applies at the next start.
			setEnvCredential(t, g, testBrowserEmail, "mine", map[string]string{"VAULT_TOKEN": "s3cret-second"}, true)
			record, err := network.ReadWorkerRecord(home, id)
			if err != nil {
				t.Fatal(err)
			}
			response, err := network.WorkerRequest(ctx, record, http.MethodPost, "/restart", "vault-restart-operation")
			if err != nil {
				t.Fatal(err)
			}
			response.Body.Close()
			if got := seen("2"); got != "s3cret-second" {
				t.Fatalf("restart saw %q", got)
			}
			cancel()
			<-stopped
			rows, err := g.store.Reader.Query("SELECT * FROM sessions")
			if err != nil {
				t.Fatal(err)
			}
			defer rows.Close()
			columns, err := rows.Columns()
			if err != nil {
				t.Fatal(err)
			}
			count := 0
			for rows.Next() {
				values := make([]any, len(columns))
				for i := range values {
					values[i] = new(sql.RawBytes)
				}
				if err := rows.Scan(values...); err != nil {
					t.Fatal(err)
				}
				for i, value := range values {
					if bytes.Contains(*value.(*sql.RawBytes), []byte("s3cret")) {
						t.Fatal("a session row holds a value in " + columns[i])
					}
				}
				count++
			}
			if count == 0 || rows.Err() != nil {
				t.Fatal("no session row to check", rows.Err())
			}
			// Everything agentpack wrote, apart from the database that stores the credential itself.
			recorded := false
			err = filepath.WalkDir(home, func(path string, entry os.DirEntry, err error) error {
				if err != nil || !entry.Type().IsRegular() || strings.HasPrefix(entry.Name(), "state.db") {
					return err
				}
				data, err := os.ReadFile(path)
				if bytes.Contains(data, []byte("s3cret")) {
					t.Error("a value was written to " + path)
				}
				recorded = recorded || bytes.Contains(data, []byte(`"vault"`)) && bytes.Contains(data, []byte(credential))
				return err
			})
			if err != nil {
				t.Fatal(err)
			}
			if !recorded {
				t.Error("no vault.use event with the connection ID was recorded")
			}
		})
	}
}

func TestListSecretsNamesOnly(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	id := setEnvCredential(t, g, testBrowserEmail, "gh", map[string]string{"VAULT_TOKEN": "s3cret-env"}, true)
	if _, err := g.saveMCPCredential(t.Context(), mcpCredential{Kind: mcp.CredentialHeader, Match: "https://x.example/mcp", Label: "X", Account: testBrowserEmail,
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Headers: native.NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer s3cret-header"})}}); err != nil {
		t.Fatal(err)
	}
	if _, err := g.CreateGitIdentity(t.Context(), testBrowserEmail, GitIdentityInput{Name: "Work", Email: "work@example.com"},
		native.GitIdentitySecret{GHToken: native.NewGitHubToken("s3cret-github"), GHLogin: "work-user", GHScopes: []string{"repo"}}); err != nil {
		t.Fatal(err)
	}
	const other = "other@example.com"
	testBrowserSession(t, g.auth, other, "other-cookie")
	mine := chatFixture(t, h, "session-mine", "")
	theirs := chatFixture(t, h, "session-theirs", "")
	member := session.BrowserActor(other)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: "session-theirs", Harness: "claude", Transport: "acp", Tools: true, StartedBy: &member}); err != nil {
		t.Fatal(err)
	}
	list := func(token string) (listed struct {
		Agents      []map[string]any           `json:"agents"`
		GitHub      []state.GitHubIdentityInfo `json:"github"`
		Connections []map[string]any           `json:"connections"`
	}, text string) {
		t.Helper()
		result, text := callTool(t, mcpClient(t, h, token), "list_secrets", nil)
		if result.IsError {
			t.Fatal(text)
		}
		data, _ := json.Marshal(result)
		if bytes.Contains(data, []byte("s3cret")) {
			t.Fatalf("a value left the gateway: %s", data)
		}
		if err := json.Unmarshal([]byte(text), &listed); err != nil {
			t.Fatal(err)
		}
		return listed, text
	}
	// The owner's chat and the owner's own MCP client see the same names.
	for _, token := range []string{mine, h.exchange(t, h.codeForm(h.code(t)), 200).Access} {
		got, text := list(token)
		env := slices.IndexFunc(got.Connections, func(connection map[string]any) bool { return connection["id"] == id })
		if len(got.GitHub) != 1 || got.GitHub[0].Login != "work-user" || !slices.Equal(got.GitHub[0].Scopes, []string{"repo"}) || len(got.Connections) != 2 || len(got.Agents) == 0 || !strings.Contains(text, "VAULT_TOKEN") || env < 0 ||
			got.Connections[env]["given_to_agents"] != true || got.Connections[1-env]["given_to_agents"] != false {
			t.Fatalf("list_secrets: %s", text)
		}
	}
	if got, text := list(theirs); len(got.GitHub) != 0 || len(got.Connections) != 0 || len(got.Agents) != 0 {
		t.Fatalf("another account saw: %s", text)
	}
	// The one route MCP gained is the list: the secret route still refuses it.
	r := httptest.NewRequest(http.MethodGet, "/api/mcp/credentials/"+id+"/secret", nil)
	w := httptest.NewRecorder()
	g.ServeAPI(w, r.WithContext(session.WithActor(r.Context(), session.Actor{Kind: "mcp", User: testBrowserEmail})), "")
	if w.Code != http.StatusForbidden {
		t.Fatalf("secret route: %d %s", w.Code, w.Body)
	}
}

func TestMCPCredentialDeleteRevokesOAuthAfterCommit(t *testing.T) {
	g, home := startCredentialGateway(t)
	const refresh = "fake-revoke-on-delete"
	revoked := make(chan struct{}, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		err := r.ParseForm()
		rows, readErr := g.store.Credentials().MCPForAccount(r.Context(), testBrowserEmail)
		if err != nil || r.Form.Get("token") != refresh || r.Form.Get("token_type_hint") != "refresh_token" || readErr != nil || len(rows) != 0 {
			t.Errorf("revocation was malformed or started before deletion committed: parse=%v rows=%d read=%v", err, len(rows), readErr)
		}
		w.WriteHeader(http.StatusOK)
		revoked <- struct{}{}
	}))
	defer server.Close()
	id, err := g.saveMCPCredential(t.Context(), mcpCredential{
		Kind: mcp.CredentialOAuth, Label: "Fake OAuth deletion", Account: testBrowserEmail,
		Client: native.MCPOAuthClient{ClientID: "fake", RevocationURL: server.URL},
		State:  native.MCPCredentialState{Generation: 1, Token: &native.MCPToken{RefreshToken: refresh}},
	})
	if err != nil {
		t.Fatal(err)
	}
	localCall(t, home, http.MethodDelete, "/api/mcp/credentials/"+id, nil, nil)
	select {
	case <-revoked:
	case <-time.After(4 * time.Second):
		t.Fatal("fake authorization server did not receive revocation")
	}
}
