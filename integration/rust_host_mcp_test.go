package integration

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// TestRustMCPGoParity runs one OAuth client and one chat through the MCP server and its OAuth
// authorization server on both gateways: metadata, registration, consent, PKCE codes, rotating
// refresh tokens, revocation, the stateless MCP transport, tool schemas and tool results.
func TestRustMCPGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	realHome, _ := os.UserHomeDir()
	isolateProcessHome(t, realHome)
	root := t.TempDir()
	goHome, rustHome := gatewayParityHomes(t, root, "mcp-node")
	now := time.Now()
	issue := obs.Event{TS: now.UTC().Add(-time.Minute), TraceID: obs.NewTrace().ID, SpanID: "0000000000000001", NodeID: "mcp-node", Proc: "gateway", Kind: "ui.error", Name: "Fixture", Level: "error", Attrs: map[string]any{"message": "fixture failure", "version": "v1.0.0"}}
	fingerprint := obs.Fingerprint(issue)
	seed, err := state.Open(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = seed.Close() })
	seedSavedSessions(t, seed, now)
	for _, identity := range []string{
		`('gh-1','owner@example.com','Work',1,'{"gh_token":"fixture-token","gh_login":"octo","gh_scopes":["repo"]}')`,
		`('gh-2','owner@example.com','No token',2,'{"gh_login":"none"}')`,
		`('gh-3','member@example.com','Other account',3,'{"gh_token":"fixture-token","gh_login":"other"}')`,
	} {
		if _, err := seed.DB.Exec("INSERT INTO git_identities(id,account,label,created_at,secret) VALUES " + identity); err != nil {
			t.Fatal(err)
		}
	}
	chatOwner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	for _, chat := range []struct {
		id, parent string
		tools      bool
	}{{"session-chat", "", true}, {"session-helper", "session-chat", true}, {"session-off", "", false}, {"session-foreign", "", false}} {
		info := session.SessionInfo{ID: chat.id, Directory: "/fixture", Harness: "claude", Mode: "dev", Transport: "acp", LastUsed: now, StartedAt: now, StartedBy: chatOwner, ParentID: chat.parent, Tools: chat.tools, State: session.TerminalState{Running: true}}
		if chat.id == "session-foreign" {
			info.StartedBy = &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "previous"}
		}
		if err := session.UpsertSession(t.Context(), seed.DB, info); err != nil {
			t.Fatal(err)
		}
		for _, home := range []string{goHome, rustHome} {
			dir := filepath.Join(home, "network", "sessions", chat.id)
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "tools.token"), []byte(chat.id+".secret"), 0600); err != nil {
				t.Fatal(err)
			}
		}
	}
	events := []string{
		`{"seq":1,"ts":1,"kind":"prompt","payload":{"text":{"text":"hello"}}}`,
		`{"seq":2,"ts":2,"kind":"agent_message_chunk","payload":{"text":{"text":"Hi, "}}}`,
		`{"seq":3,"ts":3,"kind":"agent_message_chunk","payload":{"text":{"text":"there"}}}`,
		`{"seq":4,"ts":4,"kind":"tool_call","payload":{"toolCallId":"t1","title":"Read","status":"pending"}}`,
		`{"seq":5,"ts":5,"kind":"tool_call_update","payload":{"toolCallId":"t1","status":"completed"}}`,
		`{"seq":6,"ts":6,"kind":"permission_request","payload":{"requestId":"p1","summary":"Write","options":[{"id":"ok","label":"Allow","kind":"allow_once"},{"id":"odd","label":"Odd","kind":"strange"}]}}`,
		`{"seq":7,"ts":7,"kind":"turn_end","payload":{"stopReason":"end_turn"}}`,
	}
	for i, body := range events {
		if _, err := seed.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES('session-chat',?,?)", i+1, body); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := seed.DB.Exec("UPDATE sessions SET last_seq=?,conversation_state='needs_you' WHERE id='session-chat'", len(events)); err != nil {
		t.Fatal(err)
	}
	if err := seed.Close(); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	stores := make(map[string]*state.Store, 2)
	for _, home := range []string{goHome, rustHome} {
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		stores[home] = store
		t.Cleanup(func() { _ = store.Close() })
		logs, err := obs.Open(home, obs.StoreOptions{Metadata: obs.Metadata{NodeID: "mcp-node"}, State: &obs.IssueState{Reader: store.Reader, Writer: store.DB, Transaction: store.WriteTransaction}})
		if err != nil {
			t.Fatal(err)
		}
		if err := logs.Import(t.Context(), []obs.Event{issue}); err != nil {
			t.Fatal(err)
		}
		if err := logs.Close(); err != nil {
			t.Fatal(err)
		}
	}
	recordMCPSeed(t, stores[goHome])
	recordMCPDay(t, goHome, issue.TS.Format(time.DateOnly))
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	parity := newMCPReplayRecorder(t, goURL)
	client := &http.Client{Timeout: 5 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	t.Cleanup(client.CloseIdleConnections)

	type exchange struct {
		Status  int
		Headers map[string]string
		Body    any
	}
	random := regexp.MustCompile("[0-9a-f]{64}|\\b[0-9a-f]{32}\\b")
	// Each gateway records its own resolution time.
	resolvedAt := regexp.MustCompile(`(resolved_at\\*":\\*")[^"\\]+`)
	// Values each gateway makes for itself, written as one placeholder in comparisons.
	own := map[string][]string{}
	taskID := regexp.MustCompile(`t_[0-9a-f]{16}`)
	stamp := regexp.MustCompile(`"(updated_at|last_event_at|last_used)":"[0-9T:.+-]+Z?"`)
	escapedStamp := regexp.MustCompile(`\\"(updated_at|last_event_at|last_used)\\":\\"[0-9T:.+-]+Z?\\"`)
	agnostic := false
	normalize := func(base, text string) string {
		for _, value := range own[base] {
			text = strings.ReplaceAll(text, value, "OWN")
		}
		if agnostic {
			text = stamp.ReplaceAllString(taskID.ReplaceAllString(text, "TASK"), `"$1":"TIME"`)
			text = escapedStamp.ReplaceAllString(text, `\"$1\":\"TIME\"`)
		}
		once := url.QueryEscape(base)
		text = strings.NewReplacer(base, "BASE", once, "BASE", url.QueryEscape(once), "BASE").Replace(text)
		return resolvedAt.ReplaceAllString(random.ReplaceAllString(text, "RANDOM"), "${1}TIME")
	}
	// send returns the normalized exchange and the raw body.
	send := func(base, method, path string, header map[string]string, body string) (exchange, []byte) {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
		if err != nil {
			t.Error(err)
			return exchange{}, nil
		}
		for k, v := range header {
			req.Header.Set(k, strings.ReplaceAll(v, "BASE", base))
		}
		res, err := client.Do(req)
		if err != nil {
			t.Error(err)
			return exchange{}, nil
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Error(err)
			return exchange{}, nil
		}
		if base == goURL && !strings.HasPrefix(path, "/api/logs/traces/") && (!strings.Contains(path, "/conversation?since=4") || bytes.Contains(data, []byte(`"seq":5`))) {
			parity.observe("", method, path, header, body, res, data)
		}
		out := exchange{Status: res.StatusCode, Headers: map[string]string{}}
		for _, name := range mcpResponseHeaders {
			if value := res.Header.Values(name); len(value) > 0 {
				out.Headers[name] = normalize(base, strings.Join(value, " | "))
			}
		}
		var decoded any
		if json.Unmarshal(data, &decoded) == nil {
			decoded = withoutTailnetIssues(decoded)
			raw, _ := json.Marshal(decoded)
			_ = json.Unmarshal([]byte(normalize(base, string(raw))), &decoded)
			out.Body = decoded
		} else {
			out.Body = normalize(base, string(data))
		}
		return out, data
	}
	compare := func(label string, want, got exchange) {
		t.Helper()
		if !reflect.DeepEqual(want, got) {
			var wantAny, gotAny any
			wantJSON, _ := json.Marshal(want)
			gotJSON, _ := json.Marshal(got)
			_ = json.Unmarshal(wantJSON, &wantAny)
			_ = json.Unmarshal(gotJSON, &gotAny)
			t.Errorf("%s differs:\n%s", label, strings.Join(jsonDiff("", wantAny, gotAny), "\n"))
		}
	}
	// Requests on separate gateways can run together. Join before changing the fixture.
	pair := func(call func(base string) (exchange, []byte)) (exchange, exchange, [2][]byte) {
		var want exchange
		var goBody []byte
		done := make(chan struct{})
		go func() {
			defer close(done)
			want, goBody = call(goURL)
		}()
		got, rustBody := call(rustURL)
		<-done
		return want, got, [2][]byte{goBody, rustBody}
	}
	// both sends the same request to each gateway and compares what came back.
	both := func(label, method, path string, header map[string]string, body string) (exchange, [2][]byte) {
		t.Helper()
		want, got, bodies := pair(func(base string) (exchange, []byte) { return send(base, method, path, header, body) })
		compare(label, want, got)
		return got, bodies
	}
	denied, _ := both("remote command refuses a local owner", "POST", "/api/exec", map[string]string{"Cookie": "agentpack_session=owner", "Content-Type": "application/json", "Origin": "BASE"}, `{"cmd":"exit 5"}`)
	if denied.Status != 403 {
		t.Fatalf("local browser reached /api/exec: %+v", denied)
	}
	form := map[string]string{"Content-Type": "application/x-www-form-urlencoded"}
	jsonHeader := map[string]string{"Content-Type": "application/json"}

	for _, path := range []string{"/.well-known/oauth-authorization-server", "/.well-known/oauth-authorization-server/mcp", "/.well-known/oauth-protected-resource", "/.well-known/oauth-protected-resource/mcp"} {
		both("metadata "+path, "GET", path, nil, "")
		both("wrong method "+path, "POST", path, map[string]string{"Origin": "BASE"}, "")
	}
	both("preflight", "OPTIONS", "/oauth/token", nil, "")
	both("token by GET", "GET", "/oauth/token", nil, "")
	both("unknown OAuth path", "GET", "/oauth/unknown", nil, "")
	for label, body := range map[string]string{
		"empty registration":     "",
		"trailing data":          `{"redirect_uris":["http://127.0.0.1:9/cb"]} {}`,
		"insecure redirect":      `{"redirect_uris":["http://example.com/cb"]}`,
		"unknown grant":          `{"redirect_uris":["https://example.com/cb"],"grant_types":["password"]}`,
		"null redirect list":     `{"redirect_uris":null}`,
		"unknown fields ignored": `{"redirect_uris":["https://example.com/cb"],"client_name":"A <b> & c","scope":"x","token_endpoint_auth_method":"client_secret_basic"}`,
	} {
		both("register "+label, "POST", "/oauth/register", jsonHeader, body)
	}
	register := func(base string) string {
		_, data := send(base, "POST", "/oauth/register", jsonHeader, `{"redirect_uris":["http://127.0.0.1:9/cb?x=1"],"client_name":"Fixture"}`)
		var out struct {
			ClientID string `json:"client_id"`
		}
		if json.Unmarshal(data, &out) != nil || out.ClientID == "" {
			t.Fatalf("registration failed: %s", data)
		}
		return out.ClientID
	}
	clients := map[string]string{goURL: register(goURL), rustURL: register(rustURL)}
	verifier := strings.Repeat("v", 43)
	sum := sha256.Sum256([]byte(verifier))
	challenge := base64.RawURLEncoding.EncodeToString(sum[:])
	authorizePath := func(base, client string, extra url.Values) string {
		query := url.Values{"client_id": {client}, "redirect_uri": {"http://127.0.0.1:4242/cb?x=1"}, "response_type": {"code"}, "code_challenge": {challenge}, "code_challenge_method": {"S256"}, "state": {"s t"}, "scope": {"agentpack offline_access"}, "resource": {base + "/mcp"}}
		for k, v := range extra {
			query[k] = v
		}
		return "/oauth/authorize?" + query.Encode()
	}
	owner := map[string]string{"Cookie": "agentpack_session=owner"}
	// each runs a per-gateway request whose path or body names that gateway's own client.
	each := func(label, method string, path func(base string) string, header map[string]string, body func(base string) string) [2][]byte {
		t.Helper()
		want, got, bodies := pair(func(base string) (exchange, []byte) { return send(base, method, path(base), header, body(base)) })
		for _, e := range []*exchange{&want, &got} {
			for k, v := range e.Headers {
				e.Headers[k] = strings.NewReplacer(clients[goURL], "CLIENT", clients[rustURL], "CLIENT").Replace(v)
			}
			if text, ok := e.Body.(string); ok {
				e.Body = strings.NewReplacer(clients[goURL], "CLIENT", clients[rustURL], "CLIENT").Replace(text)
			}
		}
		compare(label, want, got)
		return bodies
	}
	none := func(string) string { return "" }
	each("authorize signed out", "GET", func(base string) string { return authorizePath(base, clients[base], nil) }, nil, none)
	for label, extra := range map[string]url.Values{
		"unknown client":                       {"client_id": {"nope"}},
		"metadata client on a private address": {"client_id": {"https://127.0.0.1/client.json"}},
		"unregistered redirect":                {"redirect_uri": {"http://127.0.0.1:4242/other"}},
		"plain challenge":                      {"code_challenge_method": {"plain"}},
		"unknown scope":                        {"scope": {"admin"}},
		"foreign resource":                     {"resource": {"https://example.com/mcp"}},
	} {
		each("authorize "+label, "GET", func(base string) string { return authorizePath(base, clients[base], extra) }, owner, none)
	}
	each("authorize foreign origin", "GET", func(base string) string { return authorizePath(base, clients[base], nil) }, map[string]string{"Cookie": "agentpack_session=owner", "Origin": "https://example.com"}, none)
	consent := func(bodies [2][]byte) [2]string {
		var out [2]string
		for i, body := range bodies {
			match := regexp.MustCompile(`name="consent" value="([0-9a-f]+)"`).FindSubmatch(body)
			if match == nil {
				t.Fatalf("no consent token in %s", body)
			}
			out[i] = string(match[1])
		}
		return out
	}
	index := func(base string) int {
		if base == goURL {
			return 0
		}
		return 1
	}
	authorizeAs := func(label, decision string) [2][]byte {
		tokens := consent(each("consent page "+label, "GET", func(base string) string { return authorizePath(base, clients[base], nil) }, owner, none))
		post := map[string]string{"Cookie": "agentpack_session=owner", "Origin": "BASE", "Content-Type": "application/x-www-form-urlencoded"}
		each("consent without origin "+label, "POST", func(base string) string { return authorizePath(base, clients[base], nil) }, map[string]string{"Cookie": "agentpack_session=owner", "Content-Type": "application/x-www-form-urlencoded"}, func(base string) string { return "consent=" + tokens[index(base)] })
		redirect := func(base string) string { return authorizePath(base, clients[base], nil) }
		bodies := [2][]byte{}
		for _, base := range []string{goURL, rustURL} {
			req, _ := http.NewRequestWithContext(t.Context(), "POST", base+redirect(base), strings.NewReader("consent="+tokens[index(base)]+"&decision="+decision))
			for k, v := range post {
				req.Header.Set(k, strings.ReplaceAll(v, "BASE", base))
			}
			res, err := client.Do(req)
			if err != nil {
				t.Fatal(err)
			}
			if base == goURL {
				data, err := io.ReadAll(res.Body)
				if err != nil {
					t.Fatal(err)
				}
				parity.observe("", "POST", redirect(base), post, "consent="+tokens[index(base)]+"&decision="+decision, res, data)
			}
			_ = res.Body.Close()
			bodies[index(base)] = []byte(res.Header.Get("Location"))
		}
		locations := [2]string{}
		for i, location := range bodies {
			locations[i] = regexp.MustCompile("code=[0-9a-f]+").ReplaceAllString(string(location), "code=CODE")
		}
		if locations[0] != locations[1] || !strings.HasPrefix(locations[0], "http://127.0.0.1:4242/cb?") {
			t.Errorf("%s redirect: Go %q, Rust %q", label, locations[0], locations[1])
		}
		each("consent replay "+label, "POST", redirect, post, func(base string) string { return "consent=" + tokens[index(base)] + "&decision=allow" })
		return bodies
	}
	authorizeAs("deny", "deny")
	locations := authorizeAs("allow", "allow")
	codes := [2]string{}
	for i, location := range locations {
		u, err := url.Parse(string(location))
		if err != nil || u.Query().Get("code") == "" {
			t.Fatalf("no code in %q", location)
		}
		codes[i] = u.Query().Get("code")
	}
	tokenForm := func(values url.Values) func(string) string {
		return func(base string) string {
			v := url.Values{"client_id": {clients[base]}, "redirect_uri": {"http://127.0.0.1:4242/cb?x=1"}, "code": {codes[index(base)]}, "code_verifier": {verifier}, "grant_type": {"authorization_code"}}
			for k, value := range values {
				v[k] = value
			}
			return v.Encode()
		}
	}
	tokenPath := func(string) string { return "/oauth/token" }
	for label, values := range map[string]url.Values{
		"wrong verifier":   {"code_verifier": {strings.Repeat("w", 43)}},
		"client secret":    {"client_secret": {"x"}},
		"unknown grant":    {"grant_type": {"password"}},
		"foreign resource": {"resource": {"https://example.com/mcp"}},
		"unknown scope":    {"scope": {"admin"}},
	} {
		each("token "+label, "POST", tokenPath, form, tokenForm(values))
	}
	issued := each("token from code", "POST", tokenPath, form, tokenForm(nil))
	type tokens struct {
		Access  string `json:"access_token"`
		Refresh string `json:"refresh_token"`
	}
	parse := func(bodies [2][]byte) [2]tokens {
		var out [2]tokens
		for i, body := range bodies {
			if json.Unmarshal(body, &out[i]) != nil || out[i].Access == "" {
				t.Fatalf("no tokens in %s from %s", body, []string{"Go", "Rust"}[i])
			}
		}
		return out
	}
	first := parse(issued)
	each("code replay", "POST", tokenPath, form, tokenForm(nil))
	refresh := func(old [2]tokens) func(string) string {
		return func(base string) string {
			return url.Values{"client_id": {clients[base]}, "refresh_token": {old[index(base)].Refresh}, "grant_type": {"refresh_token"}}.Encode()
		}
	}
	second := parse(each("refresh", "POST", tokenPath, form, refresh(first)))

	parity.setPhase("transport")
	// The MCP transport and tools, as the OAuth client.
	mcpHeader := func(token string) map[string]string {
		return map[string]string{"Content-Type": "application/json", "Accept": "application/json, text/event-stream", "Authorization": "Bearer " + token}
	}
	rpcEach := func(label string, auth func(base string) string, body string) exchange {
		t.Helper()
		want, got, _ := pair(func(base string) (exchange, []byte) { return send(base, "POST", "/mcp", mcpHeader(auth(base)), body) })
		compare(label, want, got)
		return got
	}
	oauthToken := func(base string) string { return second[index(base)].Access }
	both("mcp without token", "POST", "/mcp", jsonHeader, "{}")
	both("mcp with a bad token", "POST", "/mcp", mcpHeader("nope"), "{}")
	each("mcp GET", "GET", func(string) string { return "/mcp" }, nil, none)
	for _, call := range []struct{ label, body string }{
		{"initialize", `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"x","version":"1"}}}`},
		{"initialize future", `{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"2099-01-01","capabilities":{},"clientInfo":{"name":"x","version":"1"}}}`},
		{"initialized", `{"jsonrpc":"2.0","method":"notifications/initialized"}`},
		{"ping", `{"jsonrpc":"2.0","id":2,"method":"ping"}`},
		{"unknown method", `{"jsonrpc":"2.0","id":3,"method":"nope"}`},
		{"tools/list", `{"jsonrpc":"2.0","id":4,"method":"tools/list"}`},
		{"tools/list cursor", `{"jsonrpc":"2.0","id":4,"method":"tools/list","params":{"cursor":"x"}}`},
		{"unknown tool", `{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"nope","arguments":{}}}`},
		{"extra argument", `{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"list_issues","arguments":{"bogus":1}}}`},
		{"wrong argument type", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_issue","arguments":{"fingerprint":5}}}`},
		{"missing argument", `{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"get_issue","arguments":{}}}`},
		{"list_issues", `{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_issues","arguments":{}}}`},
		{"list_issues resolved", `{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"list_issues","arguments":{"status":"resolved","cursor":"0"}}}`},
		{"list_issues bad cursor", `{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"list_issues","arguments":{"cursor":"9"}}}`},
		{"get_issue", `{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"get_issue","arguments":{"fingerprint":"0123456789abcdef"}}}`},
		{"resolve_issue", `{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"resolve_issue","arguments":{"fingerprint":"0123456789abcdef","version":"v1"}}}`},
		{"get_trace", `{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"get_trace","arguments":{"trace_id":"0123456789abcdef0123456789abcdef"}}}`},
		{"get_trace invalid", `{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"get_trace","arguments":{"trace_id":"x/y"}}}`},
		{"list_sessions", `{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"list_sessions","arguments":{}}}`},
		{"list_sessions cursor", `{"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"list_sessions","arguments":{"cursor":"2"}}}`},
		{"get_issue seeded", `{"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"get_issue","arguments":{"fingerprint":"` + fingerprint + `"}}}`},
		{"resolve_issue seeded", `{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"resolve_issue","arguments":{"fingerprint":"` + fingerprint + `","version":"v1.0.1","note":"fixed"}}}`},
		{"list_issues after resolving", `{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"list_issues","arguments":{"status":"resolved"}}}`},
		{"get_trace seeded", `{"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"get_trace","arguments":{"trace_id":"` + issue.TraceID + `"}}}`},
		{"list_secrets", `{"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":"list_secrets","arguments":{}}}`},
		{"list_nodes", `{"jsonrpc":"2.0","id":24,"method":"tools/call","params":{"name":"list_nodes","arguments":{}}}`},
		{"list_recent_folders", `{"jsonrpc":"2.0","id":25,"method":"tools/call","params":{"name":"list_recent_folders","arguments":{}}}`},
		{"list_chat_options", `{"jsonrpc":"2.0","id":26,"method":"tools/call","params":{"name":"list_chat_options","arguments":{"directory":"/fixture","agent":"codex"}}}`},
		{"list_packages missing folder", `{"jsonrpc":"2.0","id":27,"method":"tools/call","params":{"name":"list_packages","arguments":{"directory":"/fixture"}}}`},
		{"read_terminal without worker", `{"jsonrpc":"2.0","id":28,"method":"tools/call","params":{"name":"read_terminal","arguments":{"session_id":"public","limit":10}}}`},
		{"write_terminal empty", `{"jsonrpc":"2.0","id":29,"method":"tools/call","params":{"name":"write_terminal","arguments":{"session_id":"public","input":""}}}`},
		{"write_terminal without worker", `{"jsonrpc":"2.0","id":30,"method":"tools/call","params":{"name":"write_terminal","arguments":{"session_id":"public","input":"ls\r"}}}`},
		{"read_terminal of a chat without worker", `{"jsonrpc":"2.0","id":35,"method":"tools/call","params":{"name":"read_terminal","arguments":{"session_id":"session-chat","limit":10}}}`},
		{"write_terminal to a chat without worker", `{"jsonrpc":"2.0","id":36,"method":"tools/call","params":{"name":"write_terminal","arguments":{"session_id":"session-chat","input":"ls\r"}}}`},
		{"write_terminal read-only", `{"jsonrpc":"2.0","id":33,"method":"tools/call","params":{"name":"write_terminal","arguments":{"session_id":"session-foreign","input":"ls\r"}}}`},
		{"stop_session read-only", `{"jsonrpc":"2.0","id":34,"method":"tools/call","params":{"name":"stop_session","arguments":{"session_id":"session-foreign"}}}`},
		{"restart_session without worker", `{"jsonrpc":"2.0","id":31,"method":"tools/call","params":{"name":"restart_session","arguments":{"session_id":"session-chat","operation_id":"op-0123456789abcdef"}}}`},
		{"stop_session unknown", `{"jsonrpc":"2.0","id":32,"method":"tools/call","params":{"name":"stop_session","arguments":{"session_id":"nope"}}}`},
		{"read_conversation seeded", `{"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"read_conversation","arguments":{"session_id":"session-chat"}}}`},
		{"read_conversation after a cursor", `{"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"read_conversation","arguments":{"session_id":"session-chat","cursor":"3"}}}`},
		{"read_conversation bad cursor", `{"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":"read_conversation","arguments":{"session_id":"session-chat","cursor":"-1"}}}`},
		{"read_conversation unknown", `{"jsonrpc":"2.0","id":43,"method":"tools/call","params":{"name":"read_conversation","arguments":{"session_id":"session-nope"}}}`},
		{"respond_permission by decision", `{"jsonrpc":"2.0","id":44,"method":"tools/call","params":{"name":"respond_permission","arguments":{"session_id":"session-chat","request_id":"p1","decision":"allow_once"}}}`},
		{"respond_permission no such decision", `{"jsonrpc":"2.0","id":45,"method":"tools/call","params":{"name":"respond_permission","arguments":{"session_id":"session-chat","request_id":"p1","decision":"reject_once"}}}`},
		{"respond_permission unknown request", `{"jsonrpc":"2.0","id":46,"method":"tools/call","params":{"name":"respond_permission","arguments":{"session_id":"session-chat","request_id":"nope","option_id":"ok"}}}`},
		{"respond_permission bad decision", `{"jsonrpc":"2.0","id":47,"method":"tools/call","params":{"name":"respond_permission","arguments":{"session_id":"session-chat","request_id":"p1","decision":"maybe"}}}`},
		{"answer_question unknown", `{"jsonrpc":"2.0","id":48,"method":"tools/call","params":{"name":"answer_question","arguments":{"session_id":"session-chat","question_id":"q","answer":"yes"}}}`},
		{"cancel neither", `{"jsonrpc":"2.0","id":49,"method":"tools/call","params":{"name":"cancel","arguments":{}}}`},
		{"cancel without worker", `{"jsonrpc":"2.0","id":50,"method":"tools/call","params":{"name":"cancel","arguments":{"session_id":"session-chat","subagent":"s"}}}`},
		{"get_attention", `{"jsonrpc":"2.0","id":51,"method":"tools/call","params":{"name":"get_attention","arguments":{}}}`},
		{"null id", `{"jsonrpc":"2.0","id":null,"method":"ping"}`},
		{"client response", `{"jsonrpc":"2.0","id":18,"result":{}}`},
	} {
		got := rpcEach("oauth "+call.label, oauthToken, call.body)
		message, _ := got.Body.(map[string]any)
		result, _ := message["result"].(map[string]any)
		if (strings.HasSuffix(call.label, "seeded") || slices.Contains([]string{"list_sessions", "list_secrets", "list_nodes", "list_recent_folders", "list_chat_options", "read_conversation seeded", "read_conversation after a cursor", "get_attention"}, call.label)) && (result == nil || result["isError"] == true || result["structuredContent"] == nil) {
			t.Errorf("%s did not succeed: %+v", call.label, got.Body)
		}
		if text, _ := json.Marshal(got.Body); call.label == "get_attention" && !bytes.Contains(text, []byte("Claude Code in fixture asks permission: Write.")) {
			t.Errorf("get_attention missed the pending request: %s", text)
		}
	}
	// Batches: accepted before 2025-06-18 (the default without a version header), checked whole first.
	batch := func(version string) func(string) string { return func(string) string { return version } }
	for _, call := range []struct{ label, version, body string }{
		{"batch", "", `[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":"b","method":"tools/call","params":{"name":"list_issues","arguments":{"status":"resolved"}}}]`},
		{"batch of one", "2025-03-26", `[{"jsonrpc":"2.0","id":1,"method":"ping"}]`},
		{"batch of notifications", "", `[{"jsonrpc":"2.0","method":"notifications/initialized"}]`},
		{"batch with an unknown method", "", `[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"nope"}]`},
		{"batch on a current version", "2025-06-18", `[{"jsonrpc":"2.0","id":1,"method":"ping"}]`},
		{"ping without id", "", `{"jsonrpc":"2.0","method":"ping"}`},
	} {
		header := func(base string) map[string]string {
			h := mcpHeader(oauthToken(base))
			if v := batch(call.version)(base); v != "" {
				h["Mcp-Protocol-Version"] = v
			}
			return h
		}
		want, got, _ := pair(func(base string) (exchange, []byte) { return send(base, "POST", "/mcp", header(base), call.body) })
		compare("oauth "+call.label, want, got)
	}
	parity.setPhase("versions")
	const modern = "2026-07-28"
	metadata := func(version string) string {
		return fmt.Sprintf(`{"io.modelcontextprotocol/protocolVersion":%q,"io.modelcontextprotocol/clientCapabilities":{}}`, version)
	}
	callFrame := func(method, params string) string {
		return fmt.Sprintf(`{"jsonrpc":"2.0","id":1,"method":%q,"params":%s}`, method, params)
	}
	for _, operation := range []struct{ label, version, method, name, body string }{
		{"empty POST", "", "", "", ""},
		{"invalid frame version", "", "", "", `{"jsonrpc":"1.0","id":1,"method":"ping"}`},
		{"invalid frame ID", "", "", "", `{"jsonrpc":"2.0","id":true,"method":"ping"}`},
		{"notification with ID", "", "", "", `{"jsonrpc":"2.0","id":1,"method":"notifications/initialized"}`},
		{"call missing params", "", "", "", `{"jsonrpc":"2.0","id":1,"method":"tools/call"}`},
		{"list resource templates", "", "", "", callFrame("resources/templates/list", `{}`)},
		{"discover", modern, "server/discover", "", callFrame("server/discover", `{"_meta":`+metadata(modern)+`}`)},
		{"current tool list", modern, "tools/list", "", callFrame("tools/list", `{"_meta":`+metadata(modern)+`}`)},
		{"missing method header", modern, "", "", callFrame("tools/list", `{"_meta":`+metadata(modern)+`}`)},
		{"method header mismatch", modern, "server/discover", "", callFrame("tools/list", `{"_meta":`+metadata(modern)+`}`)},
		{"name header mismatch", modern, "tools/call", "wrong", callFrame("tools/call", `{"_meta":`+metadata(modern)+`,"name":"list_nodes","arguments":{}}`)},
		{"missing request metadata", modern, "tools/list", "", callFrame("tools/list", `{}`)},
		{"removed method", modern, "ping", "", callFrame("ping", `{"_meta":`+metadata(modern)+`}`)},
		{"unknown current method", modern, "does/not/exist", "", callFrame("does/not/exist", `{}`)},
		{"future version", "2027-01-01", "tools/list", "", callFrame("tools/list", `{"_meta":`+metadata("2027-01-01")+`}`)},
	} {
		want, got, _ := pair(func(base string) (exchange, []byte) {
			headers := mcpHeader(oauthToken(base))
			for k, value := range map[string]string{"Mcp-Protocol-Version": operation.version, "Mcp-Method": operation.method, "Mcp-Name": operation.name} {
				if value != "" {
					headers[k] = value
				}
			}
			return send(base, "POST", "/mcp", headers, operation.body)
		})
		compare(operation.label, want, got)
	}
	for _, base := range []string{goURL, rustURL} {
		for _, active := range []bool{false, true} {
			body := callFrame("subscriptions/listen", fmt.Sprintf(`{"_meta":%s,"notifications":{"toolsListChanged":%t,"resourcesListChanged":true}}`, metadata(modern), active))
			req, err := http.NewRequestWithContext(t.Context(), "POST", base+"/mcp", strings.NewReader(body))
			if err != nil {
				t.Fatal(err)
			}
			header := mcpHeader(oauthToken(base))
			header["Mcp-Protocol-Version"] = modern
			header["Mcp-Method"] = "subscriptions/listen"
			for name, value := range header {
				req.Header.Set(name, value)
			}
			res, err := client.Do(req)
			if err != nil {
				t.Fatal(err)
			}
			func() {
				defer res.Body.Close()
				if res.StatusCode != 200 || res.Header.Get("Content-Type") != "text/event-stream" {
					t.Fatalf("%s: subscription status %d, type %s", base, res.StatusCode, res.Header.Get("Content-Type"))
				}
				stream := bufio.NewScanner(res.Body)
				var events []string
				for stream.Scan() {
					if payload, ok := strings.CutPrefix(stream.Text(), "data: "); ok {
						events = append(events, payload)
						if active || len(events) == 2 {
							break
						}
					}
				}
				if base == goURL {
					parity.observe("subscribe", "POST", "/mcp", header, body, res, []byte(strings.Join(events, "\n")))
				}
				var ack struct {
					Method string
					Params struct {
						Notifications map[string]bool
						Meta          map[string]int `json:"_meta"`
					}
				}
				if len(events) == 0 || json.Unmarshal([]byte(events[0]), &ack) != nil || ack.Method != "notifications/subscriptions/acknowledged" || ack.Params.Notifications["toolsListChanged"] != active || ack.Params.Notifications["resourcesListChanged"] || ack.Params.Meta["io.modelcontextprotocol/subscriptionId"] != 1 {
					t.Fatalf("%s: subscription acknowledgment %v, %v", base, events, stream.Err())
				}
				if !active && (len(events) != 2 || !strings.Contains(events[1], `"resultType":"complete"`)) {
					t.Fatalf("%s: declined subscription did not complete: %v", base, events)
				}
			}()
		}
	}
	both("mcp wrong content type", "POST", "/mcp", map[string]string{"Content-Type": "text/plain", "Accept": "application/json, text/event-stream", "Authorization": "Bearer x"}, "{}")

	parity.setPhase("chat")
	// A chat's own bearer: loopback only, its account, its helpers first, and its tools switch.
	chat := func(id string) func(string) string { return func(string) string { return id + ".secret" } }
	for _, call := range []struct{ label, body string }{
		{"initialize", `{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"x","version":"1"}}}`},
		{"tools/list", `{"jsonrpc":"2.0","id":2,"method":"tools/list"}`},
		{"list_sessions", `{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_sessions","arguments":{}}}`},
		{"list_secrets", `{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_secrets","arguments":{}}}`},
		{"write_terminal", `{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"write_terminal","arguments":{"session_id":"session-helper","input":"x"}}}`},
		{"stop_session outside its tree", `{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"stop_session","arguments":{"session_id":"public"}}}`},
		{"start_session terminal forbidden for a chat", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"start_session","arguments":{"directory":"/fixture","agent":"claude","terminal":true}}}`},
		{"start_session helper name required", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"start_session","arguments":{"directory":"/fixture","agent":"claude"}}}`},
		{"fork_session helper name required", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"fork_session","arguments":{"session_id":"session-chat"}}}`},
		{"run_helper prompt required", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_helper","arguments":{"name":"Review"}}}`},
		{"restart_session outside its tree", `{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"restart_session","arguments":{"session_id":"public","operation_id":"op-0123456789abcdef"}}}`},
		{"respond_permission", `{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"respond_permission","arguments":{"session_id":"session-chat","request_id":"p1","option_id":"ok"}}}`},
		{"cancel outside its tree", `{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"cancel","arguments":{"session_id":"public"}}}`},
		{"cancel its helper", `{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"cancel","arguments":{"session_id":"session-helper"}}}`},
		{"list_chat_options", `{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"list_chat_options","arguments":{"directory":"/fixture","agent":"claude"}}}`},
	} {
		rpcEach("chat "+call.label, chat("session-chat"), call.body)
	}
	// show: a chat's agent adds cards to its own chat, through each gateway to a live worker.
	rpcEach("show from an OAuth client", oauthToken, `{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"show","arguments":{"title":"T","markdown":"m"}}}`)
	for _, call := range []struct{ label, args string }{
		{"no body", `{"title":"T"}`},
		{"height without HTML", `{"title":"T","markdown":"m","height":100}`},
		{"long title", `{"title":"` + strings.Repeat("t", 201) + `","markdown":"m"}`},
		{"image not base64", `{"title":"T","image":{"data":"%%%"}}`},
		{"image not an image", `{"title":"T","image":{"data":"aGVsbG8="}}`},
		{"missing image file", `{"title":"T","image_path":"missing.png"}`},
		{"wide table", `{"title":"T","table":{"columns":["a"],"rows":[["1","2"]]}}`},
		{"no worker", `{"title":"T","markdown":"m"}`},
	} {
		rpcEach("chat show "+call.label, chat("session-chat"), `{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"show","arguments":`+call.args+`}}`)
	}
	parity.setPhase("cards")
	acpFixture := filepath.Join(t.TempDir(), "chat.jsonl")
	acpEvents := `{"seq":1,"ts":1,"kind":"prompt","payload":{"text":{"text":"show me"}}}` + "\n"
	recordGoParity(t, "chat-events.json", []string{acpEvents})
	if err := os.WriteFile(acpFixture, []byte(acpEvents), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "1")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", acpFixture)
	startWorkers := func() map[string]network.WorkerRecord {
		t.Helper()
		workers := map[string]network.WorkerRecord{}
		for _, base := range []string{goURL, rustURL} {
			home := map[string]string{goURL: goHome, rustURL: rustHome}[base]
			workDir := t.TempDir()
			worker := conversationWorker(t, home, "", workDir, "opencode")
			store := stores[home]
			if _, err := store.DB.Exec("UPDATE sessions SET tools=1 WHERE id=?", worker.ID); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(home, "network", "sessions", worker.ID, "tools.token"), []byte(worker.ID+".secret"), 0600); err != nil {
				t.Fatal(err)
			}
			workers[base] = worker
			if base == goURL {
				parity.symbol(worker.ID, "$WORKER")
				parity.symbol(workDir, "$WORKDIR")
			}
		}
		return workers
	}
	workers := startWorkers()
	png := base64.StdEncoding.EncodeToString([]byte("\x89PNG\r\n\x1a\nfixture"))
	for _, args := range []string{
		`{"title":" Card ","markdown":"**m**","table":{"columns":["a","b"],"rows":[["1"]]}}`,
		`{"title":"Chart","html":"<p>x</p>","height":5000}`,
		`{"title":"Shot","image":{"data":"` + png + `"}}`,
	} {
		got := rpcEach("chat show "+args, func(base string) string { return workers[base].ID + ".secret" }, `{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"show","arguments":`+args+`}}`)
		if result, _ := got.Body.(map[string]any)["result"].(map[string]any); result == nil || result["isError"] == true {
			t.Errorf("show %s failed: %+v", args, got.Body)
		}
	}
	read := func(base string) exchange {
		got, _ := send(base, "POST", "/mcp", mcpHeader(workers[base].ID+".secret"), `{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"read_conversation","arguments":{"session_id":"`+workers[base].ID+`"}}}`)
		return got
	}
	// Both gateways read the chat from state, which the worker writes behind its own log.
	for _, base := range []string{goURL, rustURL} {
		for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(20 * time.Millisecond) {
			_, raw := send(base, "GET", "/api/sessions/"+workers[base].ID+"/conversation?since=4", map[string]string{"Cookie": "agentpack_session=owner"}, "")
			if bytes.Contains(raw, []byte(`"seq":5`)) {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: the chat's cards never reached state: %s", base, raw)
			}
		}
	}
	compare("chat read_conversation of its live chat", read(goURL), read(rustURL))
	var cards [2]string
	for i, base := range []string{goURL, rustURL} {
		_, history := conversationCall(t, workers[base], "GET", "/conversation", nil)
		var blocks []string
		for _, line := range strings.Split(string(history), "\n") {
			var entry struct {
				Kind    string          `json:"kind"`
				Payload json.RawMessage `json:"payload"`
			}
			if json.Unmarshal([]byte(line), &entry) == nil && entry.Kind == "rich_block" {
				blocks = append(blocks, string(entry.Payload))
			}
		}
		cards[i] = strings.Join(blocks, "\n")
	}
	if cards[0] != cards[1] || strings.Count(cards[1], "\n") != 2 {
		t.Errorf("cards differ:\nGo   %s\nRust %s", cards[0], cards[1])
	}
	recordGoParity(t, "rich-blocks.json", strings.Split(cards[0], "\n"))
	parity.setPhase("apps")
	// Project app tools, as the owner's client in a folder and as a chat's agent in its checkout.
	appDir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	parity.symbol(appDir, "$APPDIR")
	if err := os.WriteFile(filepath.Join(appDir, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	for _, home := range []string{goHome, rustHome} {
		store := stores[home]
		identity, err := network.FolderIdentity(appDir)
		if err != nil {
			t.Fatal(err)
		}
		info := session.SessionInfo{ID: "session-app", Directory: appDir, FolderID: identity, Harness: "codex", Mode: "dev", Transport: "acp", LastUsed: now, StartedAt: now, StartedBy: &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, call := range []struct{ label, auth, args string }{
		{"list_apps without a folder", "oauth", `{"name":"list_apps","arguments":{}}`},
		{"list_apps", "oauth", `{"name":"list_apps","arguments":{"directory":"` + appDir + `"}}`},
		{"define_app", "oauth", `{"name":"define_app","arguments":{"directory":"` + appDir + `","name":"web","app":{"run":"true"}}}`},
		{"read_app_logs", "oauth", `{"name":"read_app_logs","arguments":{"directory":"` + appDir + `","name":"web"}}`},
		{"stop_app", "oauth", `{"name":"stop_app","arguments":{"directory":"` + appDir + `","name":"web"}}`},
		{"start_app of an undefined app", "oauth", `{"name":"start_app","arguments":{"directory":"` + appDir + `","name":"missing"}}`},
		{"list_apps after defining", "oauth", `{"name":"list_apps","arguments":{"directory":"` + appDir + `"}}`},
		{"define_app with an unknown field", "oauth", `{"name":"define_app","arguments":{"directory":"` + appDir + `","name":"web","app":{"run":"x","command":["npm"]}}}`},
		{"define_app with a bad name", "oauth", `{"name":"define_app","arguments":{"directory":"` + appDir + `","name":"Web App","app":{"run":"x"}}}`},
		{"set_project_env", "oauth", `{"name":"set_project_env","arguments":{"directory":"` + appDir + `","name":"PORT","entry":{"value":"1"}}}`},
		{"list_apps in a missing checkout", "chat", `{"name":"list_apps","arguments":{}}`},
		{"list_apps elsewhere", "chat", `{"name":"list_apps","arguments":{"directory":"` + appDir + `"}}`},
	} {
		auth := oauthToken
		if call.auth == "chat" {
			auth = chat("session-chat")
		}
		got := rpcEach("app "+call.label, auth, `{"jsonrpc":"2.0","id":60,"method":"tools/call","params":`+call.args+`}`)
		message, _ := got.Body.(map[string]any)
		result, _ := message["result"].(map[string]any)
		if slices.Contains([]string{"list_apps", "define_app", "list_apps after defining"}, call.label) && (result == nil || result["isError"] == true) {
			t.Errorf("app %s did not succeed: %+v", call.label, got.Body)
		}
	}

	if goParityFixtureDir(t) != "" {
		for _, row := range goParitySeedRows(t, stores[goHome].DB, "sessions", "id,directory,folder_id,harness,mode,transport,started_at,last_used,started_by,node_id") {
			if strings.Contains(row, "VALUES ('session-app',") {
				identity, err := network.FolderIdentity(appDir)
				if err != nil {
					t.Fatal(err)
				}
				row = strings.NewReplacer(appDir, "$APPDIR", "'"+identity+"'", "'$APPID'").Replace(row)
				recordGoParity(t, "app-seed.json", []string{row})
			}
		}
	}
	parity.setPhase("tasks")
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	workers = startWorkers()
	// Agent tasks: session-chat asks each gateway's live chat, which answers.
	agnostic = true
	for _, base := range []string{goURL, rustURL} {
		own[base] = append(own[base], workers[base].ID)
	}
	perBase := func(label string, auth func(string) string, body func(string) string) exchange {
		t.Helper()
		want, got, _ := pair(func(base string) (exchange, []byte) {
			return send(base, "POST", "/mcp", mcpHeader(auth(base)), body(base))
		})
		compare(label, want, got)
		return got
	}
	call := func(name, args string) string {
		return `{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"` + name + `","arguments":` + args + `}}`
	}
	live := func(base string) string { return workers[base].ID + ".secret" }
	asked := map[string]string{}
	for _, base := range []string{goURL, rustURL} {
		_, raw := send(base, "POST", "/mcp", mcpHeader("session-chat.secret"), call("send_message", `{"session_id":"`+workers[base].ID+`","text":"Summarize the cards."}`))
		var answer struct {
			Result struct {
				Structured struct {
					TaskID string `json:"task_id"`
				} `json:"structuredContent"`
			} `json:"result"`
		}
		if json.Unmarshal(raw, &answer) != nil || answer.Result.Structured.TaskID == "" {
			t.Fatalf("%s: send_message from a chat failed: %s", base, raw)
		}
		asked[base] = answer.Result.Structured.TaskID
	}
	perBase("tasks of the asking chat", chat("session-chat"), func(string) string { return call("tasks", `{}`) })
	perBase("tasks of the asked chat", live, func(string) string { return call("tasks", `{}`) })
	// The asking agent waits for its task while the answer arrives: the answer completes the wait.
	waited := map[string]chan exchange{goURL: make(chan exchange, 1), rustURL: make(chan exchange, 1)}
	for _, base := range []string{goURL, rustURL} {
		go func() {
			got, _ := send(base, "POST", "/mcp", mcpHeader("session-chat.secret"), call("wait", `{"task_ids":["`+asked[base]+`"],"timeout_seconds":10}`))
			waited[base] <- got
		}()
	}
	time.Sleep(10 * time.Millisecond)
	perBase("reply", live, func(base string) string { return call("reply", `{"task_id":"`+asked[base]+`","text":"Three cards."}`) })
	answered := <-waited[rustURL]
	compare("wait for the answer", <-waited[goURL], answered)
	if text, _ := json.Marshal(answered.Body); !bytes.Contains(text, []byte(`"reached":true`)) || !bytes.Contains(text, []byte(`"state":"completed"`)) {
		t.Errorf("the answer did not complete the asking agent's wait: %s", text)
	}
	perBase("reply again", live, func(base string) string { return call("reply", `{"task_id":"`+asked[base]+`","text":"Again."}`) })
	perBase("tasks after the reply", live, func(base string) string { return call("tasks", `{"task_ids":["`+asked[base]+`"]}`) })
	perBase("wait for an answered task", chat("session-chat"), func(base string) string {
		return call("wait", `{"task_ids":["`+asked[base]+`"],"timeout_seconds":1}`)
	})
	perBase("wait for sessions", chat("session-chat"), func(base string) string {
		return call("wait", `{"session_ids":["session-helper","session-gone"],"until":"idle","timeout_seconds":1}`)
	})
	perBase("cancel the task", chat("session-chat"), func(base string) string { return call("cancel", `{"task_id":"`+asked[base]+`"}`) })
	perBase("cancel a task it did not send", live, func(base string) string { return call("cancel", `{"task_id":"`+asked[base]+`"}`) })
	perBase("a person's message", oauthToken, func(base string) string {
		return call("send_message", `{"session_id":"`+workers[base].ID+`","text":"Thanks."}`)
	})
	for _, refusal := range []struct{ label, auth, args string }{
		{"reply from a person", "oauth", call("reply", `{"task_id":"t_0123456789abcdef","text":"x"}`)},
		{"tasks from a person", "oauth", call("tasks", `{}`)},
		{"ask itself", "chat", call("send_message", `{"session_id":"session-chat","text":"x"}`)},
		{"ask an invalid chat", "chat", call("send_message", `{"session_id":"public","text":"x"}`)},
		{"empty message", "chat", call("send_message", `{"session_id":"session-helper","text":"  "}`)},
		{"unknown reply state", "chat", call("reply", `{"task_id":"t_0123456789abcdef","text":"x","state":"working"}`)},
		{"reply to an unknown task", "chat", call("reply", `{"task_id":"t_0123456789abcdef","text":"x"}`)},
		{"wait for nothing", "chat", call("wait", `{}`)},
		{"remote image path", "oauth", call("send_message", `{"session_id":"session-helper","text":"x","images":[{"path":"/tmp/x.png"}]}`)},
		{"two image sources", "chat", call("send_message", `{"session_id":"session-helper","text":"x","images":[{"path":"a.png","data":"aGk="}]}`)},
	} {
		auth := oauthToken
		if refusal.auth == "chat" {
			auth = chat("session-chat")
		}
		perBase(refusal.label, auth, func(string) string { return refusal.args })
	}
	agnostic = false
	rpcEach("chat tools off", chat("session-off"), `{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_issues","arguments":{}}}`)
	rpcEach("chat wrong secret", chat("session-chat.wrong"), `{"jsonrpc":"2.0","id":5,"method":"ping"}`)
	each("chat bearer elsewhere", "GET", func(string) string { return "/api/sessions" }, map[string]string{"Authorization": "Bearer session-chat.secret"}, none)

	parity.setPhase("traces")
	// A tool's failure is recorded on its own MCP request's trace, never on another request's.
	for _, home := range []string{goHome, rustHome} {
		store := stores[home]
		if _, err := store.DB.Exec("UPDATE git_identities SET secret=json_set(secret,'$.gh_scopes','unreadable') WHERE id='gh-1'"); err != nil {
			t.Fatal(err)
		}
	}
	traced := func(base, method, path string, header map[string]string, body string) string {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		for k, v := range header {
			req.Header.Set(k, v)
		}
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		_, _ = io.Copy(io.Discard, res.Body)
		_ = res.Body.Close()
		if base == goURL {
			parity.observe("trace", method, path, header, body, res, nil)
		}
		trace := res.Header.Get("X-Agentpack-Trace")
		if trace == "" {
			t.Fatalf("%s %s: no trace", base, path)
		}
		return trace
	}
	failedIn := func(base, trace string) bool {
		_, events := send(base, "GET", "/api/logs/traces/"+trace, map[string]string{"Cookie": "agentpack_session=owner"}, "")
		return bytes.Contains(events, []byte(`"level":"error"`))
	}
	for _, base := range []string{goURL, rustURL} {
		before := traced(base, "GET", "/api/agents/defaults", map[string]string{"Cookie": "agentpack_session=owner"}, "")
		failing := traced(base, "POST", "/mcp", mcpHeader(oauthToken(base)), `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_secrets","arguments":{}}}`)
		for deadline := time.Now().Add(5 * time.Second); !failedIn(base, failing); time.Sleep(50 * time.Millisecond) {
			if time.Now().After(deadline) {
				t.Fatalf("%s: the tool failure is missing from its MCP request's trace", base)
			}
		}
		if failedIn(base, before) {
			t.Errorf("%s: the tool failure landed on an earlier request's trace", base)
		}
		if base == goURL {
			parity.observe("failed_trace", "GET", "/api/logs/traces/"+failing, owner, "", &http.Response{StatusCode: 200}, []byte("true"))
			parity.observe("clean_trace", "GET", "/api/logs/traces/"+before, owner, "", &http.Response{StatusCode: 200}, []byte("false"))
		}
	}
	rpcEach("list_secrets with unreadable scopes", oauthToken, `{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_secrets","arguments":{}}}`)

	parity.setPhase("revoke")
	// Rotation: replaying a spent refresh token revokes its whole family.
	each("refresh replay", "POST", tokenPath, form, refresh(first))
	rpcEach("revoked family", oauthToken, `{"jsonrpc":"2.0","id":1,"method":"ping"}`)
	for i, location := range authorizeAs("for revocation", "allow") {
		u, _ := url.Parse(string(location))
		codes[i] = u.Query().Get("code")
	}
	third := parse(each("code for revocation", "POST", tokenPath, form, tokenForm(nil)))
	rpcEach("before revocation", func(base string) string { return third[index(base)].Access }, `{"jsonrpc":"2.0","id":1,"method":"ping"}`)
	// A slow MCP client (here, a stalled body) holds its own MCP thread, never the gateway.
	for _, base := range []string{goURL, rustURL} {
		conn, err := net.Dial("tcp", strings.TrimPrefix(base, "http://"))
		if err != nil {
			t.Fatal(err)
		}
		if err := conn.SetDeadline(time.Now().Add(time.Second)); err != nil {
			_ = conn.Close()
			t.Fatal(err)
		}
		if _, err := fmt.Fprintf(conn, "POST /mcp HTTP/1.1\r\nHost: %s\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nExpect: 100-continue\r\nContent-Length: 100\r\n\r\n", strings.TrimPrefix(base, "http://"), third[index(base)].Access); err != nil {
			_ = conn.Close()
			t.Fatal(err)
		}
		response, err := http.ReadResponse(bufio.NewReader(conn), nil)
		if err != nil {
			_ = conn.Close()
			t.Fatal(err)
		}
		_ = response.Body.Close()
		if response.StatusCode != http.StatusContinue {
			_ = conn.Close()
			t.Fatalf("%s: expected 100 Continue before stalling body, got %s", base, response.Status)
		}
		if base == goURL {
			parity.observe("stall", "POST", "/mcp", mcpHeader(third[index(base)].Access), "", response, nil)
		}
		if got, _ := send(base, "GET", "/healthz", nil, ""); got.Status != 200 {
			t.Errorf("%s: a stalled MCP request blocked the gateway: %+v", base, got)
		}
		_ = conn.Close()
	}
	revoke := func(string) string { return "/oauth/revoke" }
	each("revoke by another client", "POST", revoke, form, func(base string) string {
		return url.Values{"token": {third[index(base)].Refresh}, "client_id": {"other"}}.Encode()
	})
	each("revoke", "POST", revoke, form, func(base string) string { return url.Values{"token": {third[index(base)].Refresh}}.Encode() })
	each("revoke unknown", "POST", revoke, form, func(string) string { return "token=nope" })
	rpcEach("after revocation", func(base string) string { return third[index(base)].Access }, `{"jsonrpc":"2.0","id":1,"method":"ping"}`)
	if bytes.Equal(issued[0], issued[1]) {
		t.Fatal("both gateways issued the same tokens")
	}
}

// jsonDiff names each path where two decoded JSON values differ, with both values.
func jsonDiff(path string, want, got any) []string {
	if reflect.DeepEqual(want, got) {
		return nil
	}
	switch w := want.(type) {
	case map[string]any:
		if g, ok := got.(map[string]any); ok {
			var out []string
			for key := range w {
				out = append(out, jsonDiff(path+"."+key, w[key], g[key])...)
			}
			for key := range g {
				if _, ok := w[key]; !ok {
					out = append(out, jsonDiff(path+"."+key, nil, g[key])...)
				}
			}
			return out
		}
	case []any:
		if g, ok := got.([]any); ok && len(g) == len(w) {
			var out []string
			for i := range w {
				out = append(out, jsonDiff(fmt.Sprintf("%s[%d]", path, i), w[i], g[i])...)
			}
			return out
		}
	}
	if w, ok := want.(string); ok {
		if g, ok := got.(string); ok {
			i := 0
			for i < len(w) && i < len(g) && w[i] == g[i] {
				i++
			}
			from := max(0, i-60)
			return []string{fmt.Sprintf("  %s at %d: Go %q, Rust %q", path, i, w[from:min(len(w), i+120)], g[from:min(len(g), i+120)])}
		}
	}
	short := func(v any) string {
		data, _ := json.Marshal(v)
		if len(data) > 300 {
			return string(data[:300]) + "…"
		}
		return string(data)
	}
	return []string{fmt.Sprintf("  %s: Go %s, Rust %s", path, short(want), short(got))}
}

// withoutTailnetIssues drops the issue the Go gateway records when this machine runs no
// Tailscale daemon, from issue lists and from JSON tool text, so both hosts list the same.
func withoutTailnetIssues(value any) any {
	switch v := value.(type) {
	case map[string]any:
		for key, item := range v {
			v[key] = withoutTailnetIssues(item)
		}
		if issues, ok := v["issues"].([]any); ok {
			kept := []any{}
			for _, issue := range issues {
				if kind, _ := issue.(map[string]any)["kind"].(string); !strings.HasPrefix(kind, "gateway.tailnet") {
					kept = append(kept, issue)
				}
			}
			v["issues"] = kept
		}
		if text, ok := v["text"].(string); ok && v["type"] == "text" {
			var inner any
			if json.Unmarshal([]byte(text), &inner) == nil {
				data, _ := json.Marshal(withoutTailnetIssues(inner))
				v["text"] = string(data)
			}
		}
	case []any:
		for i := range v {
			v[i] = withoutTailnetIssues(v[i])
		}
	}
	return value
}

// TestRustMCPCodeGoParity compares the code catalogue, guest results and cell wait protocol.
func TestRustMCPCodeGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	guest := os.Getenv("AGENTPACK_RUST_CODEMODE")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	realHome, _ := os.UserHomeDir()
	isolateProcessHome(t, realHome)
	root := t.TempDir()
	goHome, rustHome := gatewayParityHomes(t, root, "mcp-code-node")
	upstream, legacy := codeModeMCPFixture(t)
	packageRoot := seedMCPPackageCheckout(t, root)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	for _, home := range []string{goHome, rustHome} {
		if guest != "" {
			pinMCPCodeGuest(t, home, guest)
		}
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		at := time.Date(2026, 1, 1, 3, 0, 0, 0, time.UTC)
		wp14Exec(t, store, "INSERT INTO usage_hourly(hour,node_id,harness,folder_id,model,turns,input_tokens) VALUES(?,'mcp-code-node','codex','fixture','model',1,17)", at.Unix())
		wp14Exec(t, store, "INSERT INTO limits(node_id,harness,snapshot,collected_at) VALUES('mcp-code-node','codex',?,?)",
			`{"harness":"codex","state":"available","observed_at":"2026-01-01T03:00:00Z","windows":[{"id":"primary","label":"Primary","used_percent":12.5}]}`, time.Now().UnixMilli())
		for _, item := range []struct{ id, directory string }{{"source", packageRoot}, {"install", filepath.Join(home, "install")}} {
			if err := os.MkdirAll(item.directory, 0700); err != nil {
				t.Fatal(err)
			}
			if item.id == "install" {
				if err := os.WriteFile(filepath.Join(item.directory, "agentpack.toml"), []byte("[dependencies]\n"), 0600); err != nil {
					t.Fatal(err)
				}
			}
			identity, err := network.FolderIdentity(item.directory)
			if err != nil {
				t.Fatal(err)
			}
			row := session.SessionInfo{ID: "session-library-" + item.id, NodeID: "mcp-code-node", Directory: item.directory, FolderID: identity, Harness: "claude", Mode: "default", Transport: "acp", Tools: true, StartedBy: &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}, LastUsed: time.Now(), StartedAt: time.Now()}
			if err := session.UpsertSession(t.Context(), store.DB, row); err != nil {
				t.Fatal(err)
			}
		}
		for _, credential := range []struct{ id, email string }{{"inbox", "owner@example.com"}, {"foreign", "member@example.com"}} {
			if _, err := store.DB.ExecContext(t.Context(), `INSERT INTO mcp_credentials(id,match,kind,account,state) VALUES (?, ?, 'header', ?, '{"status":"connected","generation":1,"headers":{"x-test-connection":"fixture-credential-value"}}')`, credential.id, upstream, credential.email); err != nil {
				t.Fatal(err)
			}
		}
		for _, id := range []string{"session-code", "session-other", "session-library-source"} {
			now := time.Now()
			owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
			chat := session.SessionInfo{ID: id, NodeID: "mcp-code-node", Directory: root, Harness: "claude", Mode: "dev", Transport: "acp", LastUsed: now, StartedAt: now, StartedBy: owner, Tools: true, CodeMode: true, State: session.TerminalState{Running: true}}
			if id != "session-library-source" {
				if err := session.UpsertSession(t.Context(), store.DB, chat); err != nil {
					t.Fatal(err)
				}
			}
			dir := filepath.Join(home, "network", "sessions", id)
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "tools.token"), []byte(id+".secret"), 0600); err != nil {
				t.Fatal(err)
			}
			if id == "session-code" {
				bindings := map[string]any{
					"in-box": map[string]any{"url": upstream, "credential": "inbox"},
					"hidden": map[string]any{"url": upstream, "credential": "foreign"},
					"legacy": map[string]any{"url": legacy, "sse": true, "headers": map[string]string{"X-Test-Connection": "fixture-credential-value"}},
				}
				bindings["stdio"] = map[string]any{"command": os.Args[0], "args": []string{"-test.run=^TestRustMCPStdioFixture$"}, "env": map[string]string{"AGENTPACK_TEST_MCP_STDIO": "1"}}
				snapshot, err := json.Marshal(bindings)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(dir, "mcp-code-servers.json"), snapshot, 0600); err != nil {
					t.Fatal(err)
				}
			}
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
	}
	// The Go native loader reads the process-level pin before the first script.
	t.Setenv("AGENTPACK_HOME", goHome)
	library, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = library.Close() })
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{
		Library: projectartifacts.LibraryOptions{Store: library},
		Install: projectParityInstall(goHome),
	})
	client := &http.Client{Timeout: 5 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	recording := goParityFixtureDir(t) != ""
	var observations []map[string]any
	replacements := []string{packageRoot, "$PACKAGE_SOURCE", filepath.Join(goHome, "install"), "$INSTALL"}
	cell := regexp.MustCompile("Script running for [^\\n]+? with cell ID ([0-9a-f]{16})")
	cellCount := 0
	type toolResult struct {
		Content    []struct{ Text string }              `json:"content"`
		IsError    bool                                 `json:"isError"`
		Tools      []struct{ Name, Description string } `json:"tools"`
		Structured map[string]any                       `json:"structuredContent"`
	}
	request := func(t *testing.T, base, chat, method string, params any) toolResult {
		t.Helper()
		message, err := json.Marshal(map[string]any{"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
		if err != nil {
			t.Fatal(err)
		}
		req, err := http.NewRequestWithContext(t.Context(), "POST", base+"/mcp", bytes.NewReader(message))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		req.Header.Set("Authorization", "Bearer "+chat+".secret")
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		var out struct {
			Result toolResult      `json:"result"`
			Error  json.RawMessage `json:"error"`
		}
		if res.StatusCode != 200 || json.Unmarshal(data, &out) != nil || len(out.Error) != 0 || (len(out.Result.Content) == 0 && len(out.Result.Tools) == 0) {
			t.Fatalf("%s %s: %d %s", base, method, res.StatusCode, data)
		}
		for i, item := range out.Result.Content {
			var value any
			if json.Unmarshal([]byte(item.Text), &value) == nil {
				canonical, _ := json.Marshal(value)
				out.Result.Content[i].Text = string(canonical)
			}
		}
		if recording && base == goURL {
			projection := out.Result
			projection.Content = slices.Clone(projection.Content)
			if spec, _ := out.Result.Structured["spec"].(string); strings.HasPrefix(spec, "library/") {
				replacements = append(replacements, spec, "$LIBRARY_SPEC")
				projection.Structured = map[string]any{
					"name": out.Result.Structured["name"], "changed": out.Result.Structured["changed"],
					"content_hash": out.Result.Structured["content_hash"],
				}
				text, err := json.Marshal(projection.Structured)
				if err != nil {
					t.Fatal(err)
				}
				projection.Content[0].Text = string(text)
			}
			for i, item := range projection.Content {
				if id := cell.FindStringSubmatch(item.Text); len(id) == 2 {
					cellCount++
					replacements = append(replacements, id[1], fmt.Sprintf("$CELL_%d", cellCount))
					projection.Content[i].Text = strings.Replace(item.Text, id[0], "Script running for 0s with cell ID "+id[1], 1)
				}
			}
			normalize := strings.NewReplacer(replacements...)
			freeze := func(value any) json.RawMessage {
				data, err := json.Marshal(value)
				if err != nil {
					t.Fatal(err)
				}
				return json.RawMessage(normalize.Replace(string(data)))
			}
			observations = append(observations, map[string]any{"case": t.Name(), "chat": chat, "method": method, "params": freeze(params), "result": freeze(projection)})
		}
		return out.Result
	}
	tool := func(t *testing.T, base, chat, name string, args map[string]any) toolResult {
		return request(t, base, chat, "tools/call", map[string]any{"name": name, "arguments": args})
	}
	both := func(t *testing.T, chat, name string, args map[string]any) toolResult {
		t.Helper()
		want := tool(t, goURL, chat, name, args)
		got := tool(t, rustURL, chat, name, args)
		if !reflect.DeepEqual(got, want) {
			t.Errorf("%s Rust %+v, Go %+v", name, got, want)
		}
		return got
	}
	for _, lane := range []string{goURL, rustURL} {
		for _, chat := range []string{"session-code", "session-other"} {
			list := request(t, lane, chat, "tools/list", map[string]any{})
			for _, tool := range list.Tools {
				if tool.Name == "execute" && (strings.Contains(tool.Description, "- mcp__in_box__echo_message({message}): Echo a message.") != (chat == "session-code") || strings.Contains(tool.Description, "mcp__hidden__")) {
					t.Errorf("%s %s execute listed the wrong connected tools: %s", lane, chat, tool.Description)
				}
			}
		}
	}
	connected := both(t, "session-code", "tool_search", map[string]any{"query": "tools.mcp__in_box__echo_message", "limit": 1})
	if connected.IsError || !strings.Contains(connected.Content[0].Text, "declare function mcp__in_box__echo_message") {
		t.Fatalf("tool_search did not find the connected tool: %+v", connected)
	}
	searched := both(t, "session-code", "tool_search", map[string]any{"query": "tools.list_sessions", "limit": 1})
	if searched.IsError || !strings.Contains(searched.Content[0].Text, "declare function list_sessions") {
		t.Fatalf("tool_search did not find list_sessions: %+v", searched)
	}
	t.Run("pinned guest", func(t *testing.T) {
		if guest == "" {
			t.Skip("set AGENTPACK_RUST_CODEMODE to the release Code Mode dylib")
		}
		for _, tc := range [][2]string{
			{"text('hello'); return 40 + 2;", "hello\n42"},
			{"return (await tools.mcp__in_box__echo_message({message:'hello'})).echo;", "hello"},
			{"return (await tools.mcp__legacy__echo_message({message:'legacy'})).echo;", "legacy"},
			{"return ALL_TOOLS.some(tool => tool.name === 'mcp__in_box__echo_message');", "true"},
			{"return await tools.mcp__in_box__echo_message({message:'reflect'});", "Error: connected MCP tool failed"},
			{"const [a,b] = await Promise.all([tools.list_sessions({}), tools.list_sessions({})]); return a.sessions.length + b.sessions.length;", "8"},
			{"store('key', {answer:42}); return load('key').answer;", "42"},
			{"await new Promise(resolve => setTimeout(resolve, 1)); return 'timer';", "timer"},
			{"throw Error('fixture error');", "Error at line 1: fixture error"},
			{"text('before'); exit(); text('after');", "before"},
		} {
			got := both(t, "session-code", "execute", map[string]any{"code": tc[0]})
			if got.IsError || got.Content[0].Text != tc[1] {
				t.Errorf("execute %q: %+v", tc[0], got)
			}
		}
		if runtime.GOOS != "windows" {
			got := both(t, "session-code", "execute", map[string]any{"code": "return await tools.mcp__stdio__ping({});"})
			if got.IsError || got.Content[0].Text != "pong" {
				t.Fatalf("stdio ping: %+v", got)
			}
		}
		for _, base := range []string{goURL, rustURL} {
			got := tool(t, base, "session-code", "execute", map[string]any{"code": "text('first'); yield_control(); return 'second';"})
			id := regexp.MustCompile("cell ID ([0-9a-f]{16})").FindStringSubmatch(got.Content[0].Text)
			if got.IsError || len(id) != 2 || !strings.HasPrefix(got.Content[0].Text, "first\n") {
				t.Fatalf("%s did not yield: %+v", base, got)
			}
			args := map[string]any{"cell_id": id[1]}
			foreign := tool(t, base, "session-other", "wait_cell", args)
			if !foreign.IsError || !strings.Contains(foreign.Content[0].Text, "unknown cell") {
				t.Errorf("%s exposed a foreign cell: %+v", base, foreign)
			}
			for i := 0; i < 2; i++ {
				end := tool(t, base, "session-code", "wait_cell", args)
				if end.IsError || end.Content[0].Text != "second" {
					t.Errorf("%s returned the wrong cell result: %+v", base, end)
				}
			}
			spinning := tool(t, base, "session-code", "execute", map[string]any{"code": "// @exec: {\"yield_time_ms\": 5}\nwhile (true) {}"})
			id = regexp.MustCompile("cell ID ([0-9a-f]{16})").FindStringSubmatch(spinning.Content[0].Text)
			if len(id) != 2 {
				t.Fatalf("%s did not return the running cell: %+v", base, spinning)
			}
			terminated := tool(t, base, "session-code", "wait_cell", map[string]any{"cell_id": id[1], "terminate": true})
			if terminated.IsError || terminated.Content[0].Text != "Error: Stopped by wait_cell terminate" {
				t.Errorf("%s did not cancel the guest: %+v", base, terminated)
			}
		}
	})
	t.Run("usage and limits", func(t *testing.T) {
		const chat = "session-library-source"
		limits := both(t, chat, "get_limits", map[string]any{})
		rows, _ := limits.Structured["limits"].([]any)
		if limits.IsError || len(rows) != 1 || rows[0].(map[string]any)["harness"] != "codex" {
			t.Fatalf("limits: %+v", limits)
		}
		offline := both(t, chat, "get_limits", map[string]any{"node": "offline"})
		if !offline.IsError {
			t.Fatalf("limits on an unknown node: %+v", offline)
		}
		usage := both(t, chat, "get_usage", map[string]any{"from": "2026-01-01T04:00:00+02:00", "to": "2026-01-02T00:00:00Z"})
		report, _ := usage.Structured["usage"].(map[string]any)
		hours, _ := report["hourly"].([]any)
		if len(hours) != 1 || hours[0].(map[string]any)["input_tokens"] != float64(17) {
			t.Fatalf("usage missed the fixture hour: %+v", usage)
		}
		for _, key := range []string{"hourly", "sessions", "samples", "coverage"} {
			if _, ok := report[key]; usage.IsError || !ok {
				t.Fatalf("usage has no %s: %+v", key, usage)
			}
		}
		invalid := both(t, chat, "get_usage", map[string]any{"from": "2026-01-01"})
		if !invalid.IsError || invalid.Content[0].Text != "from and to must be RFC 3339 times" {
			t.Fatalf("invalid usage range: %+v", invalid)
		}
	})
	t.Run("project packages", func(t *testing.T) {
		listed := both(t, "session-library-source", "list_project_artifacts", map[string]any{"directory": packageRoot})
		items, _ := listed.Structured["items"].([]any)
		if listed.IsError || len(items) != 1 {
			t.Fatalf("artifact inventory: %+v", listed)
		}
		item := items[0].(map[string]any)
		args := map[string]any{"directory": packageRoot, "operation_id": strings.Repeat("d", 32), "name": "mcp-fixture", "items": []any{map[string]any{"id": item["id"], "content_hash": item["content_hash"]}}}
		if pm == "" {
			t.Skip("set AGENTPACK_RUST_PM for the save and install round trip")
		}
		var contentHash string
		for lane, base := range []string{goURL, rustURL} {
			saved := tool(t, base, "session-library-source", "save_project_package", args)
			spec, _ := saved.Structured["spec"].(string)
			hash, _ := saved.Structured["content_hash"].(string)
			if saved.IsError || !strings.HasPrefix(spec, "library/") || hash == "" || saved.Structured["name"] != "mcp-fixture" || saved.Structured["changed"] != true {
				t.Fatalf("%s save: %+v", base, saved)
			}
			if lane == 0 {
				contentHash = hash
			} else if hash != contentHash {
				t.Fatalf("saved tree hash: Go %s, Rust %s", contentHash, hash)
			}
			folder := filepath.Join([]string{goHome, rustHome}[lane], "install")
			got := tool(t, base, "session-library-source", "install_package", map[string]any{"directory": folder, "spec": spec})
			if got.IsError || got.Structured["installed"] != true {
				t.Fatalf("%s install: %+v", base, got)
			}
			lock, err := os.ReadFile(filepath.Join(folder, "pack.lock"))
			if err != nil || !bytes.Contains(lock, []byte(hash)) {
				t.Fatalf("%s installed lockfile missing content hash: %s %v", base, lock, err)
			}
		}
	})
	if recording {
		recordGoParity(t, "code.json", observations)
	}
}

func codeModeMCPFixture(t *testing.T) (string, string) {
	t.Helper()
	server := sdk.NewServer(&sdk.Implementation{Name: "test-upstream", Version: "1"}, nil)
	server.AddTool(&sdk.Tool{
		Name: "echo-message", Description: "Echo a message. The first sentence describes it.",
		InputSchema: map[string]any{"type": "object", "required": []string{"message"}, "properties": map[string]any{"message": map[string]string{"type": "string"}}},
	}, func(_ context.Context, req *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		var input struct{ Message string }
		if err := json.Unmarshal(req.Params.Arguments, &input); err != nil {
			return nil, err
		}
		if input.Message == "reflect" {
			input.Message = "fixture-credential-value"
		}
		return &sdk.CallToolResult{StructuredContent: map[string]string{"echo": input.Message}}, nil
	})
	withHeader := func(handler http.Handler) *httptest.Server {
		upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("X-Test-Connection") != "fixture-credential-value" {
				t.Error("connected MCP did not attach the selected account's credential")
				http.Error(w, "credential required", http.StatusUnauthorized)
				return
			}
			handler.ServeHTTP(w, r)
		}))
		t.Cleanup(func() { upstream.CloseClientConnections(); upstream.Close() })
		return upstream
	}
	factory := func(*http.Request) *sdk.Server { return server }
	httpServer := withHeader(sdk.NewStreamableHTTPHandler(factory, &sdk.StreamableHTTPOptions{JSONResponse: true}))
	sseServer := withHeader(sdk.NewSSEHandler(factory, nil))
	return httpServer.URL, sseServer.URL
}

func TestRustMCPStdioFixture(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_MCP_STDIO") == "" {
		t.Skip("connected MCP child process")
	}
	server := sdk.NewServer(&sdk.Implementation{Name: "stdio-fixture", Version: "1"}, nil)
	sdk.AddTool(server, &sdk.Tool{Name: "ping", Description: "Ping"}, func(_ context.Context, _ *sdk.CallToolRequest, _ struct{}) (*sdk.CallToolResult, any, error) {
		return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: "pong"}}}, nil, nil
	})
	if err := server.Run(context.Background(), &sdk.StdioTransport{}); err != nil {
		os.Exit(1)
	}
	os.Exit(0)
}

func seedMCPPackageCheckout(t *testing.T, root string) string {
	t.Helper()
	checkout := filepath.Join(root, "package-source")
	skill := filepath.Join(checkout, ".agents", "skills", "proof", "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(skill), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(skill, []byte("# Proof\n"), 0600); err != nil {
		t.Fatal(err)
	}
	git := exec.CommandContext(t.Context(), "git", "init", "-q", checkout)
	if out, err := git.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v %s", err, out)
	}
	return checkout
}

func pinMCPCodeGuest(t *testing.T, home, path string) {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	digest := fmt.Sprintf("%x", sha256.Sum256(data))
	dir := filepath.Join(home, "agentpack-libs", "codemode", "0.1.0", digest)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "libap_codemode"+filepath.Ext(path)), data, 0700); err != nil {
		t.Fatal(err)
	}
	lock := fmt.Sprintf(`{"pins":{"codemode":{"abi_major":1,"libraries":[{"name":"codemode","version":"0.1.0","sha256":{"%s/%s":"%s"}}]}}}`, runtime.GOOS, runtime.GOARCH, digest)
	if err := os.WriteFile(filepath.Join(home, "libs.lock"), []byte(lock), 0600); err != nil {
		t.Fatal(err)
	}
}

// TestRustMCPWorkerExecGoParity exercises the private worker protocol with a live fake agent.
func TestRustMCPWorkerExecGoParity(t *testing.T) {
	host, db, pm := rustHost(t), os.Getenv("AGENTPACK_RUST_DB"), os.Getenv("AGENTPACK_RUST_PM")
	if runtime.GOOS == "windows" || db == "" || pm == "" {
		t.Skip("requires POSIX fake adapter and the DB and PM libraries")
	}
	claude := filepath.Join(filepath.Dir(db), rustParityLibraryName("harness_claude"))
	if _, err := os.Stat(claude); err != nil {
		t.Skip("build the Claude harness dylib beside ap_db")
	}
	root := isolatedConversationHome(t)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", filepath.Join(t.TempDir(), "unavailable-library"))
	t.Setenv("AGENTPACK_TEST_ACP", "")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	binary := installBrowserParity(t, root, host, db)
	installProjectParityLibrary(t, root, "pm", pm)
	installProjectParityLibrary(t, root, "harness_claude", claude)
	fake := filepath.Join(root, "node")
	t.Setenv("PATH", root+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("CLAUDE_CODE_PATH", fake)
	const adapter = `#!/bin/sh
if [ "$1" = --version ]; then echo 2.0.0; exit 0; fi
while IFS= read -r line; do
 id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
 case "$line" in
 *'"method":"initialize"'*) result='{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"mcpCapabilities":{"http":true}}}' ;;
 *'"method":"session/new"'*) printf '%s\n' "$line" > .relay-fixture.json; result='{"sessionId":"mcp-code-worker"}' ;;
 *'"id":'*) result='{}' ;;
 *) continue ;;
 esac
 printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
`
	writeACPFile(t, fake, adapter)
	goHome, rustHome := gatewayParityHomes(t, root, "fixture-cancel-node")
	for _, lane := range []struct{ name, host, home string }{{"go", "", goHome}, {"rust", binary, rustHome}} {
		t.Run(lane.name, func(t *testing.T) {
			home := lane.home
			t.Setenv("AGENTPACK_HOME", home)
			seedTestAdapters(t, home)
			record := lane.name == "go" && goParityFixtureDir(t) != ""
			if record {
				files := captureStagingReplayTree(t, filepath.Join(home, "adapters"), "home/adapters", strings.NewReplacer())
				recordGoParity(t, "adapters.json", files)
			}
			workspace := filepath.Join(root, "work-"+lane.name)
			if err := os.Mkdir(workspace, 0700); err != nil {
				t.Fatal(err)
			}
			const hookDirectory = "hook-cwd"
			const hook = `{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"IFS= read -r input; case \"$input\" in *WP08_AGENT_ONLY*) if [ ! -f .fixture-hook-root ]; then printf 'hook ran outside the command directory' >&2; exit 2; fi; : > .fixture-hook-ran;; esac"}]}]}}`
			writeACPFile(t, filepath.Join(workspace, ".agents", "hooks", "hooks.json"), hook)
			writeACPFile(t, filepath.Join(workspace, hookDirectory, ".fixture-hook-root"), "")
			releaseStream := make(chan struct{})
			handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.Header().Set("Content-Type", "application/json")
				if strings.HasSuffix(r.URL.Path, "/agent-env") {
					if r.URL.Query().Get("git") == "1" {
						w.Header().Set("X-Agentpack-Agent-Env", "git")
						_, _ = io.WriteString(w, `{"env":{"WP08_GRANTED":"synthetic-value"},"masked":["WP08_GRANTED"]}`)
					} else {
						_, _ = io.WriteString(w, `{"env":{"WP08_AGENT_ONLY":"synthetic-agent-value"},"masked":["WP08_AGENT_ONLY"]}`)
					}
					return
				}
				if r.URL.Path != "/mcp" {
					_, _ = io.WriteString(w, `{}`)
					return
				}
				if r.Method != "POST" || !strings.HasPrefix(r.Header.Get("Authorization"), "Bearer session-") || r.Header.Get("Agentpack-Crew-Delivery") != "" {
					t.Error("MCP relay changed the caller or forwarded a supplied Crew proof")
					w.WriteHeader(403)
				}
				if r.Header.Get("Mcp-Method") != "" {
					if r.Header.Get("Mcp-Protocol-Version") != "2026-07-28" || r.Header.Get("Mcp-Method") != "tools/call" || r.Header.Get("Mcp-Name") != "test" || r.Header.Get("Mcp-Param-Mode") != "fixture" {
						t.Error("relay dropped MCP routing headers")
					}
					w.Header().Set("Content-Type", "text/event-stream")
					_, _ = io.WriteString(w, "data: first\n\n")
					w.(http.Flusher).Flush()
					select {
					case <-releaseStream:
						_, _ = io.WriteString(w, "data: done\n\n")
					case <-r.Context().Done():
					}
					return
				}
				_, _ = io.WriteString(w, `{"jsonrpc":"2.0","id":1,"result":{}}`)
			})
			networkDir := filepath.Join(home, "network")
			if err := os.MkdirAll(networkDir, 0700); err != nil {
				t.Fatal(err)
			}
			startUpstream := func() *httptest.Server {
				server := httptest.NewServer(handler)
				t.Cleanup(server.Close)
				if err := os.WriteFile(filepath.Join(networkDir, "node.json"), []byte(fmt.Sprintf(`{"address":%q,"secret":%q}`, server.Listener.Addr().String(), strings.Repeat("a", 64))), 0600); err != nil {
					t.Fatal(err)
				}
				return server
			}
			upstream := startUpstream()
			owner := session.Actor{Kind: "browser", Node: "fixture-cancel-node", User: "owner@example.com", Incarnation: "owner-fixture"}
			launch := network.WorkerLaunch{Program: fake, Directory: workspace, StageInWorker: true, Transport: "acp", Session: session.SessionInfo{Harness: "claude", Transport: "acp", Directory: workspace, StartedBy: &owner, Tools: true}}
			id := startParityWorker(t, home, lane.host, launch)
			rec, err := network.ReadWorkerRecord(home, id)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = network.StopWorker(context.Background(), home, id) })
			var sessionNew struct {
				Params struct {
					MCPServers []struct {
						Name, URL string
						Headers   []struct{ Name, Value string }
					} `json:"mcpServers"`
				}
			}
			for deadline := time.Now().Add(2 * time.Second); ; time.Sleep(10 * time.Millisecond) {
				raw, err := os.ReadFile(filepath.Join(workspace, ".relay-fixture.json"))
				if err == nil && json.Unmarshal(raw, &sessionNew) == nil {
					break
				}
				if time.Now().After(deadline) {
					t.Fatal("adapter did not receive session/new")
				}
			}
			found := false
			var pings []map[string]any
			var recordedStream map[string]any
			for _, server := range sessionNew.Params.MCPServers {
				if server.Name != "agentpack" || server.URL == "" {
					continue
				}
				found = true
				ping := func() {
					req, err := http.NewRequestWithContext(t.Context(), "POST", server.URL, strings.NewReader(`{"jsonrpc":"2.0","method":"ping","id":1}`))
					if err != nil {
						t.Fatal(err)
					}
					for _, header := range server.Headers {
						req.Header.Set(header.Name, header.Value)
					}
					req.Header.Set("Agentpack-Crew-Delivery", "fabricated")
					response, err := (&http.Client{Timeout: time.Second}).Do(req)
					if err != nil {
						t.Fatal(err)
					}
					raw, err := io.ReadAll(response.Body)
					response.Body.Close()
					if err != nil || response.StatusCode != 200 || !bytes.Contains(raw, []byte(`"result":{}`)) {
						t.Fatalf("relay ping failed: %d %v", response.StatusCode, err)
					}
					if record {
						pings = append(pings, map[string]any{"status": response.StatusCode, "body": json.RawMessage(raw)})
					}
				}
				ping()
				upstream.Close()
				startUpstream()
				ping()
				req, err := http.NewRequestWithContext(t.Context(), "POST", server.URL, strings.NewReader(`{"jsonrpc":"2.0","method":"tools/call","id":1}`))
				if err != nil {
					t.Fatal(err)
				}
				for _, header := range server.Headers {
					req.Header.Set(header.Name, header.Value)
				}
				routing := map[string]string{"Mcp-Protocol-Version": "2026-07-28", "Mcp-Method": "tools/call", "Mcp-Name": "test", "Mcp-Param-Mode": "fixture"}
				for k, value := range routing {
					req.Header.Set(k, value)
				}
				stream, err := (&http.Client{Timeout: 2 * time.Second}).Do(req)
				if err != nil {
					close(releaseStream)
					t.Fatal(err)
				}
				prefix := make([]byte, len("data: first\n\n"))
				_, err = io.ReadFull(stream.Body, prefix)
				close(releaseStream)
				tail, tailErr := io.ReadAll(stream.Body)
				stream.Body.Close()
				if err != nil || tailErr != nil || stream.Header.Get("Content-Type") != "text/event-stream" || string(prefix) != "data: first\n\n" || string(tail) != "data: done\n\n" {
					t.Fatalf("relay did not flush the stream: %q %q %v %v", prefix, tail, err, tailErr)
				}
				recordedStream = map[string]any{"routing": routing, "prefix": string(prefix), "tail": string(tail), "content_type": stream.Header.Get("Content-Type")}
			}
			if !found {
				t.Fatal("adapter did not receive the Agentpack HTTP relay")
			}
			const cell = "0123456789abcdef"
			const tag = "script-cell-" + cell
			var observations []map[string]any
			capture := func(path, input, decision string, status int, body []byte) {
				if record {
					observations = append(observations, map[string]any{"path": path, "input": input, "decision": decision, "status": status, "body": json.RawMessage(body)})
				}
			}
			post := func(path, body string) []byte {
				t.Helper()
				status, raw := conversationCall(t, rec, "POST", path, []byte(body))
				if status != 200 {
					t.Fatalf("%s: %d %s", path, status, raw)
				}
				switch path {
				case "/exec/script", "/exec/start", "/exec":
					if path == "/exec/start" {
						capture(path, body, "", status, []byte(`{"call":"$CALL"}`))
					} else {
						capture(path, body, "", status, raw)
					}
				case "/exec/done":
					var request map[string]any
					if err := json.Unmarshal([]byte(body), &request); err != nil {
						t.Fatal(err)
					}
					request["call"] = "$CALL"
					input, err := json.Marshal(request)
					if err != nil {
						t.Fatal(err)
					}
					capture(path, string(input), "", status, raw)
				}
				return raw
			}
			post("/exec/script", `{"cell_id":"`+cell+`","code":"return 42;"}`)
			started := post("/exec/start", `{"cell":"`+tag+`","title":"list_sessions","input":{}}`)
			var call struct{ Call string }
			if err := json.Unmarshal(started, &call); err != nil || call.Call == "" {
				t.Fatalf("start response: %s", started)
			}
			post("/exec/done", fmt.Sprintf(`{"call":%q,"cell":"%s","result":{"output":"done"}}`, call.Call, tag))
			post("/exec/script", `{"cell_id":"`+cell+`","result":{"cell_id":"`+cell+`","running":true,"output":"progress"}}`)
			image := []byte("\x89PNG\r\n\x1a\nscript fixture")
			sha := fmt.Sprintf("%x", sha256.Sum256(image))
			post("/exec/script", fmt.Sprintf(`{"cell_id":%q,"result":{"cell_id":%q,"result":42},"images":[{"data":%q,"mime_type":"image/png"},{"data":"YQ==","mime_type":"image/png"}]}`, cell, cell, base64.StdEncoding.EncodeToString(image)))
			blobStatus, blob := conversationCall(t, rec, "GET", "/blobs/"+sha, nil)
			if code, raw := blobStatus, blob; code != 200 || !bytes.Equal(raw, image) {
				t.Fatalf("script attachment retrieval: %d %q", code, raw)
			}
			invalid := `{"cell_id":"` + cell + `","result":{"cell_id":"` + cell + `","running":"true"}}`
			invalidStatus, invalidBody := conversationCall(t, rec, "POST", "/exec/script", []byte(invalid))
			if code, raw := invalidStatus, invalidBody; code != 409 || strings.TrimSpace(string(raw)) != "invalid script cell result" {
				t.Fatalf("malformed script result: %d %s", code, raw)
			}
			client := &http.Client{Timeout: 6 * time.Second}
			t.Cleanup(client.CloseIdleConnections)
			answered := map[string]bool{}
			send := func(path, body, decision string) []byte {
				t.Helper()
				req, err := http.NewRequestWithContext(t.Context(), "POST", "http://"+rec.Address+path, strings.NewReader(body))
				if err != nil {
					t.Fatal(err)
				}
				req.Header.Set("Authorization", "Bearer "+rec.Secret)
				req.Header.Set("Content-Type", "application/json")
				type response struct {
					status int
					body   []byte
					err    error
				}
				done := make(chan response, 1)
				go func() {
					res, err := client.Do(req)
					if err != nil {
						done <- response{err: err}
						return
					}
					defer res.Body.Close()
					bytes, err := io.ReadAll(res.Body)
					done <- response{res.StatusCode, bytes, err}
				}()
				var ask string
				requestID := regexp.MustCompile(`"requestId":"([^"]+)"`)
				deadline := time.Now().Add(time.Second)
				for time.Now().Before(deadline) {
					_, history := conversationCall(t, rec, "GET", "/conversation", nil)
					matches := requestID.FindAllSubmatch(history, -1)
					for i := len(matches) - 1; i >= 0; i-- {
						candidate := string(matches[i][1])
						if !answered[candidate] {
							ask = candidate
							break
						}
					}
					if ask != "" {
						break
					}
					select {
					case answer := <-done:
						t.Fatalf("command returned before permission: %+v", answer)
					case <-time.After(5 * time.Millisecond):
					}
				}
				if ask == "" {
					t.Fatal("worker never asked for permission")
				}
				answered[ask] = true
				post("/conversation/permission", fmt.Sprintf(`{"request_id":%q,"option_id":%q}`, ask, decision))
				select {
				case answer := <-done:
					if answer.err != nil || answer.status != 200 {
						t.Fatalf("%s: %d %s %v", path, answer.status, answer.body, answer.err)
					}
					if len(answer.body) > 1024*1024 {
						var bounded network.ExecResult
						if err := json.Unmarshal(answer.body, &bounded); err != nil {
							t.Fatal(err)
						}
						projection, _ := json.Marshal(map[string]any{"stdout_bytes": len(bounded.Stdout), "ends_in_y": strings.HasSuffix(bounded.Stdout, "y"), "exit_code": bounded.ExitCode, "truncated": bounded.Truncated})
						capture(path, body, decision, answer.status, projection)
					} else if path == "/exec/ask" {
						capture(path, body, decision, answer.status, []byte(`{"call":"$CALL"}`))
					} else {
						capture(path, body, decision, answer.status, answer.body)
					}
					return answer.body
				case <-t.Context().Done():
					t.Fatal("worker request did not finish")
					return nil
				}
			}
			raw := send("/exec", `{"cmd":"printf %s ${WP08_AGENT_ONLY-isolated}:$WP08_GRANTED; printf err >&2; exit 7","cwd":"`+hookDirectory+`","timeout_ms":-1,"cell":"`+tag+`"}`, "allow")
			var out network.ExecResult
			if err := json.Unmarshal(raw, &out); err != nil || out.ExitCode != 7 || out.Stdout != "isolated:[redacted]" || out.Stderr != "err" || out.Truncated {
				t.Fatalf("exec result: %s", raw)
			}
			if _, err := os.Stat(filepath.Join(workspace, hookDirectory, ".fixture-hook-ran")); err != nil {
				t.Fatalf("pre-tool hook did not run in the command directory: %v", err)
			}
			const deniedInput = `{"cmd":"printf %s $WP08_AGENT_ONLY"}`
			deniedStatus, deniedBody := conversationCall(t, rec, "POST", "/exec", []byte(deniedInput))
			if deniedStatus != 409 || strings.TrimSpace(string(deniedBody)) != "hook ran outside the command directory" {
				t.Fatalf("pre-tool hook did not preserve the denial: %d %q", deniedStatus, deniedBody)
			}
			var complete network.ExecResult
			bounded := send("/exec", `{"cmd":"printf -v chunk '%08192d' 0; for ((i=0;i<128;i++)); do printf '%s' \"$chunk\"; done; printf y","timeout_ms":-1}`, "allow")
			if err := json.Unmarshal(bounded, &complete); err != nil || !complete.Truncated || complete.ExitCode != 0 || len(complete.Stdout) != 1<<20 || !strings.HasSuffix(complete.Stdout, "y") {
				t.Fatalf("bounded shell tail: stdout=%d truncated=%v exit=%d, decode=%v", len(complete.Stdout), complete.Truncated, complete.ExitCode, err)
			}
			asked := send("/exec/ask", `{"cmd":"printf harmless","machine":"fixture-peer","cell":"`+tag+`"}`, "allow")
			if err := json.Unmarshal(asked, &call); err != nil || call.Call == "" {
				t.Fatalf("ask response: %s", asked)
			}
			post("/exec/done", fmt.Sprintf(`{"call":%q,"cell":"%s","result":{"output":"remote result"}}`, call.Call, tag))
			const patch = "*** Begin Patch\n*** Add File: nested/proof.txt\n+one\n+two\n*** End Patch"
			changed := send("/exec", fmt.Sprintf("{\"cell\":%q,\"file\":{\"op\":\"patch\",\"patch\":%q}}", tag, patch), "allow")
			if err := json.Unmarshal(changed, &out); err != nil || out.Stdout != "A nested/proof.txt" {
				t.Fatalf("patch result: %s", changed)
			}
			read := post("/exec", `{"file":{"op":"read","path":"nested/proof.txt","offset":2,"limit":1}}`)
			if err := json.Unmarshal(read, &out); err != nil || out.Stdout != "two\n" {
				t.Fatalf("read result: %s", read)
			}
			_, history := conversationCall(t, rec, "GET", "/conversation", nil)
			matches := []string{`"_cell":"` + tag + `"`, `"title":"execute"`, `"title":"list_sessions"`, `"rawOutput":"done"`, `"title":"apply_patch"`, `"type":"diff"`, `"output":"progress"`, `"blob":"sha256:` + sha + `"`, `[image not shown: unsupported image type]`}
			for _, value := range matches {
				if !bytes.Contains(history, []byte(value)) {
					t.Errorf("missing transcript match %s", value)
				}
			}
			if record {
				recordGoParity(t, "worker.json", []any{map[string]any{
					"adapter": adapter, "hook": json.RawMessage(hook), "hook_directory": hookDirectory, "pings": pings, "commands": observations, "history": matches, "stream": recordedStream,
					"blocked": map[string]any{"input": deniedInput, "status": deniedStatus, "body": strings.TrimSpace(string(deniedBody))},
					"blob":    map[string]any{"path": "/blobs/" + sha, "status": blobStatus, "bytes": blob},
					"invalid": map[string]any{"input": invalid, "status": invalidStatus, "body": strings.TrimSpace(string(invalidBody))},
				}})
			}
		})
	}
}

// TestRustMCPSessionStartGoParity exercises launch tools through gateways with real worker launchers.
func TestRustMCPSessionStartGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" || runtime.GOOS == "windows" {
		t.Skip("requires the DB library and managed POSIX gateways")
	}
	root := isolatedConversationHome(t)
	workspace := t.TempDir()
	folderID, err := network.FolderIdentity(workspace)
	if err != nil {
		t.Fatal(err)
	}
	firstReply := filepath.Join(root, "first-reply.jsonl")
	if err := os.WriteFile(firstReply, []byte(`{"seq":1,"ts":1,"kind":"agent_message_chunk","payload":{"text":{"text":"ready"}}}`+"\n"), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", firstReply)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-mcp-start")
	store := openCrewThreadStore(t, goHome)
	owner := &session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture", Node: "fixture-mcp-start"}
	base := session.SessionInfo{ID: "session-mcp-root", Directory: workspace, FolderID: folderID, Harness: "codex", Mode: "default", Transport: "acp", StartedBy: owner, Tools: true, LastUsed: time.Now(), State: session.TerminalState{Running: true}}
	ended := base
	ended.ID, ended.AgentSessionID, ended.EndedAt, ended.State.Running = "session-mcp-stopped", "fixture-native", time.Now(), false
	for _, row := range []session.SessionInfo{base, ended} {
		if err := session.UpsertSession(t.Context(), store.DB, row); err != nil {
			t.Fatal(err)
		}
	}
	if err := session.EndSession(t.Context(), store.DB, ended.ID, session.TerminalState{}); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goNode, rustNode := startCrewThreadParity(t, root, goHome, rustHome, host, db)
	const token = "session-mcp-root.fixture"
	for _, home := range []string{goHome, rustHome} {
		path := filepath.Join(home, "network", "sessions", "session-mcp-root", "tools.token")
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(token), 0600); err != nil {
			t.Fatal(err)
		}
	}
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	homes := []string{goHome, rustHome}
	stopAtCleanup(t, homes, ended.ID)
	stores := []*state.Store{openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)}
	for _, store := range stores {
		defer store.Close()
	}
	parentTest := t
	for _, test := range []struct{ name, args string }{
		{"start_session", fmt.Sprintf(`{"directory":%q,"agent":"codex","mode":"default","name":"MCP start","prompt":"Please verify the fixture."}`, workspace)},
		{"run_helper", `{"name":"MCP helper","prompt":"Please check the fixture."}`},
		{"top_level", fmt.Sprintf(`{"directory":%q,"agent":"codex","mode":"default","name":"MCP top-level start","top_level":true}`, workspace)},
		{"fork_session", `{"session_id":"session-mcp-stopped","name":"MCP fork"}`},
		{"restart_session", `{"session_id":"session-mcp-stopped","operation_id":"op-0123456789abcdef"}`},
	} {
		t.Run(test.name, func(t *testing.T) {
			var answers []any
			for lane, node := range []network.NodeRecord{goNode, rustNode} {
				tool := test.name
				if tool == "top_level" {
					tool = "start_session"
				}
				body := fmt.Sprintf(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":%q,"arguments":%s}}`, tool, test.args)
				req, err := http.NewRequestWithContext(t.Context(), "POST", "http://"+node.Address+"/mcp", strings.NewReader(body))
				if err != nil {
					t.Fatal(err)
				}
				req.Header.Set("Content-Type", "application/json")
				req.Header.Set("Accept", "application/json, text/event-stream")
				req.Header.Set("Authorization", "Bearer "+token)
				res, err := client.Do(req)
				if err != nil {
					t.Fatal(err)
				}
				raw, err := io.ReadAll(res.Body)
				res.Body.Close()
				var out struct {
					Result struct {
						IsError           bool
						StructuredContent map[string]any
					}
				}
				if err != nil || res.StatusCode != 200 || json.Unmarshal(raw, &out) != nil || out.Result.IsError || out.Result.StructuredContent == nil {
					t.Fatalf("%s %s: %d %s", []string{"Go", "Rust"}[lane], test.name, res.StatusCode, raw)
				}
				started := ended.ID
				home := homes[lane]
				result := out.Result.StructuredContent
				if test.name == "run_helper" {
					if id, _ := result["task_id"].(string); !strings.HasPrefix(id, "t_") {
						t.Fatalf("expected a helper task: %#v", result)
					}
					result, _ = result["session"].(map[string]any)
				}
				if test.name != "restart_session" {
					id, _ := result["id"].(string)
					if strings.HasPrefix(id, "session-") {
						stopAtCleanup(parentTest, []string{home}, id)
						started = id
					}
					var parent any = base.ID
					if test.name == "top_level" {
						parent = nil
					}
					if !strings.HasPrefix(id, "session-") || result["parent_id"] != parent {
						t.Fatalf("unexpected started chat: %#v", result)
					}
					if test.name == "top_level" {
						store := stores[lane]
						var origin string
						if err := store.Reader.QueryRow("SELECT origin_id FROM sessions WHERE id=?", id).Scan(&origin); err != nil || origin != base.ID {
							t.Fatalf("top-level creator = %q, err=%v", origin, err)
						}
					}
					if test.name == "start_session" || test.name == "run_helper" {
						store := stores[lane]
						for deadline := time.Now().Add(2 * time.Second); ; time.Sleep(10 * time.Millisecond) {
							var count int
							err := store.Reader.QueryRow("SELECT count(*) FROM agent_tasks WHERE role='in' AND from_session=? AND to_session=?", base.ID, id).Scan(&count)
							if err != nil {
								t.Fatal(err)
							}
							if count == 1 {
								break
							}
							if time.Now().After(deadline) {
								t.Fatalf("%s did not deliver the first prompt", []string{"Go", "Rust"}[lane])
							}
						}
					}
					delete(result, "id")
					delete(result, "last_used")
					delete(result, "last_event_at")
				}
				if lane == 1 {
					awaitStart(t, stores[lane].Reader, started, 0)
				}
				answers = append(answers, result)
			}
			if diff := jsonDiff("result", answers[0], answers[1]); len(diff) > 0 {
				t.Error(strings.Join(diff, "\n"))
			}
			if goParityFixtureDir(t) != "" {
				canonical, err := filepath.EvalSymlinks(workspace)
				if err != nil {
					t.Fatal(err)
				}
				normalize := strings.NewReplacer(canonical, "$WORKSPACE", workspace, "$WORKSPACE")
				output, err := json.Marshal(answers[0])
				if err != nil {
					t.Fatal(err)
				}
				tool := test.name
				if tool == "top_level" {
					tool = "start_session"
				}
				recordGoParity(t, "start.json", []any{map[string]any{"tool": tool, "args": normalize.Replace(test.args), "result": json.RawMessage(normalize.Replace(string(output)))}})
			}
		})
	}
}
