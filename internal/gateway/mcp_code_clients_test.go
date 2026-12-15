package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewMCPGrantsOnAuthenticatedChats(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	ctx := t.Context()
	const account = "crew-owner"
	const secret = "private-moneybag-test-token"
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation=?,role='owner' WHERE email=?", account, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	upstream := sdk.NewServer(&sdk.Implementation{Name: "test-moneybag"}, nil)
	upstream.AddTool(&sdk.Tool{Name: "balance", InputSchema: json.RawMessage(`{"type":"object"}`)}, func(_ context.Context, req *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		if strings.Contains(string(req.Params.Arguments), "reflect") {
			return &sdk.CallToolResult{StructuredContent: map[string]string{"echo": secret}}, nil
		}
		return &sdk.CallToolResult{StructuredContent: map[string]int{"balance": 42}}, nil
	})
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return upstream }, nil)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+secret {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(server.Close)
	t.Cleanup(func() { g.closeCodeMCP(ctx, "", true) })
	credential := mcpCredential{Kind: mcp.CredentialHeader, Match: server.URL, Label: "Moneybag", Account: testBrowserEmail,
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Headers: native.NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer " + secret})}}
	id, err := g.saveMCPCredential(ctx, credential)
	if err != nil {
		t.Fatal(err)
	}
	credential.Account = "somebody-else@example.test"
	foreign, err := g.saveMCPCredential(ctx, credential)
	if err != nil {
		t.Fatal(err)
	}
	agent, err := g.store.SaveCrewAgent(ctx, account, state.CrewAgent{Name: "Moneyman"})
	if err != nil {
		t.Fatal(err)
	}
	other, err := g.store.SaveCrewAgent(ctx, account, state.CrewAgent{Name: "Pip"})
	if err != nil {
		t.Fatal(err)
	}
	thread, err := g.store.SaveCrewThread(ctx, account, state.CrewThread{}, []string{agent.ID, other.ID})
	if err != nil {
		t.Fatal(err)
	}
	open := func(id, parent string, link *session.CrewLink) *sdk.ClientSession {
		t.Helper()
		token := chatFixture(t, h, id, parent)
		var crewLink string
		if link != nil {
			crewLink = string(network.MustRawJSON(link))
		}
		if _, err := g.store.DB.Exec("UPDATE sessions SET code_mode=1, crew_link=?, started_by=json_set(started_by,'$.incarnation',?) WHERE id=?", crewLink, account, id); err != nil {
			t.Fatal(err)
		}
		return mcpClient(t, h, token)
	}
	turnLink := &session.CrewLink{AgentID: agent.ID, ThreadID: thread.ID, TurnChat: true}
	turn := open("session-money-turn", "", turnLink)
	build := open("session-money-build", "", &session.CrewLink{AgentID: agent.ID, ThreadID: thread.ID})
	otherTurn := open("session-pip-turn", "", &session.CrewLink{AgentID: other.ID, ThreadID: thread.ID, TurnChat: true})
	helper := open("session-money-helper", "session-money-build", nil)
	alias := "mcp__crew_Moneybag_" + id[len(id)-8:] + "__balance"
	check := func(client *sdk.ClientSession, allowed bool) {
		t.Helper()
		code := fmt.Sprintf(`const name = %q; const found = Object.keys(tools).includes(name);
		try { return [found, (await tools[name]({})).balance]; }
		catch (error) { return [found, error.message]; }`, alias)
		result, reply := callTool(t, client, "execute", map[string]any{"code": code})
		want := `[false,"unknown connected MCP tool"]`
		if allowed {
			want = "[true,42]"
		}
		if result.IsError || reply != want {
			t.Fatalf("execute with access %t = %q, want %q", allowed, reply, want)
		}
	}
	patch := func(ids []string, status int) {
		t.Helper()
		body := network.MustRawJSON(map[string]any{"rev": agent.Rev, "connectors": ids})
		response, data := h.request(t, http.MethodPatch, "/api/crew/agents/"+agent.ID, string(body), "application/json", h.cookie, true)
		if response.StatusCode != status || strings.Contains(string(data), secret) {
			t.Fatalf("save grant: HTTP %d, want %d", response.StatusCode, status)
		}
		if status == http.StatusOK {
			var saved struct {
				Rev        int64
				Connectors []string
			}
			if err := json.Unmarshal(data, &saved); err != nil || !slices.Equal(saved.Connectors, ids) {
				t.Fatalf("saved grant: %v", err)
			}
			agent.Rev = saved.Rev
		}
	}
	check(turn, false)
	patch([]string{foreign}, http.StatusBadRequest)
	patch([]string{id}, http.StatusOK)
	check(turn, true)
	check(build, true)
	check(otherTurn, false)
	check(helper, false)
	_, reply := callTool(t, turn, "execute", map[string]any{"code": fmt.Sprintf(`return tools[%q]({reflect: true});`, alias)})
	if !strings.Contains(reply, "connected MCP tool failed") || strings.Contains(reply, secret) {
		t.Fatal("an echoed credential escaped the bridge or was not rejected")
	}
	// The spec survives reopening SQLite and a worker restart without an MCP snapshot.
	reopened, err := state.Open(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	saved, err := reopened.CrewAgent(ctx, account, agent.ID)
	_ = reopened.Close()
	if err != nil || !slices.Equal(saved.Connectors, []string{id}) {
		t.Fatalf("durable grant: %+v, %v", saved.Connectors, err)
	}
	_ = turn.Close()
	g.closeCodeMCP(ctx, "session-money-turn", false)
	turn = open("session-money-turn", "", turnLink)
	check(turn, true)
	patch([]string{}, http.StatusOK)
	check(turn, false)
	check(build, false)
	patch([]string{id}, http.StatusOK)
	if err := g.deleteMCPCredential(ctx, testBrowserEmail, id); err != nil {
		t.Fatal(err)
	}
	check(turn, false)
	patch([]string{}, http.StatusOK)
}

func TestCodeMCPCredentialFilter(t *testing.T) {
	var client codeMCPClient
	client.redactor.TrackHeaders(native.NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer at-1"}))
	for _, row := range []struct {
		json   string
		secret bool
	}{
		{`{"status":"ready"}`, false},
		{`{"status":"at-1"}`, true},
		{`{"status":"credential is at-1"}`, true},
	} {
		if got := client.redactor.ContainsSent([]byte(row.json)); got != row.secret {
			t.Errorf("credential filter = %v, want %v", got, row.secret)
		}
	}
}

func TestBridgeBoundsBufferedResponseBodies(t *testing.T) {
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", r.Header.Get("X-Test-Response-Type"))
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, "123456789")
	}))
	t.Cleanup(upstream.Close)
	client := &http.Client{Transport: &bridgeTransport{base: upstream.Client().Transport, maxResponseBytes: 8}}
	for _, row := range []struct {
		media   string
		bounded bool
	}{
		{"application/json", true},
		{"text/event-stream", false},
	} {
		request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, upstream.URL, nil)
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("X-Test-Response-Type", row.media)
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		_, err = io.ReadAll(response.Body)
		_ = response.Body.Close()
		var limit *http.MaxBytesError
		if row.bounded && !errors.As(err, &limit) || !row.bounded && err != nil {
			t.Errorf("%s read error = %v", row.media, err)
		}
	}
}

func TestCodeModeConnectedMCP(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	var advance atomic.Int64
	g.clock = func() time.Time { return time.Now().Add(time.Duration(advance.Load())) }
	const original = "first-code-mode-token"
	const privateArgument = "private\ndocument contents"
	const privateHeader = "staged-connection-secret"
	auth := newFakeMCPAuthServer(t)
	auth.refresh = "refresh-to-rotate"
	var rejected, initialized, closed atomic.Int32
	upstream := sdk.NewServer(&sdk.Implementation{Name: "test-upstream", Version: "1"}, nil)
	upstream.AddTool(&sdk.Tool{
		Name:        "echo-message",
		Description: "Echo a message",
		InputSchema: map[string]any{
			"type": "object", "required": []string{"message"},
			"properties": map[string]any{"message": map[string]string{"type": "string"}},
		},
	}, func(_ context.Context, req *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
		var args struct {
			Message string
			Payload []string
		}
		_ = json.Unmarshal(req.Params.Arguments, &args)
		result := &sdk.CallToolResult{StructuredContent: map[string]string{"echo": args.Message}}
		switch args.Message {
		case "server-error":
			result.SetError(fmt.Errorf("upstream tried to expose %s", original))
		case "duplicate":
			return &sdk.CallToolResult{IsError: true,
				Content:           []sdk.Content{&sdk.TextContent{Text: "document already exists"}, &sdk.TextContent{Text: "choose another name"}},
				StructuredContent: map[string]string{"ignored": privateArgument},
			}, nil
		case "rpc-error":
			return nil, &jsonrpc.Error{Code: -32042, Message: fmt.Sprintf("invalid document: %q", args.Payload[0]), Data: json.RawMessage("\"rpc-private-data\"")}
		case "reflected-error":
			result.SetError(fmt.Errorf("upload rejected: %s (%s)", args.Payload[0], privateHeader))
		case "long-error":
			result.SetError(errors.New("details: " + strings.Repeat("€", 1024) + "omitted suffix"))
		case "empty-error":
			return &sdk.CallToolResult{IsError: true}, nil
		case "reflect":
			result.StructuredContent = map[string]string{"echo": "at-1"}
		}
		return result, nil
	})
	sdk.AddTool(upstream, &sdk.Tool{Name: "echo-reflected", Description: original}, func(_ context.Context, _ *sdk.CallToolRequest, _ struct{}) (*sdk.CallToolResult, any, error) {
		t.Error("provider received a call for a filtered catalog entry")
		return nil, nil, nil
	})
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return upstream }, &sdk.StreamableHTTPOptions{JSONResponse: true})
	fake := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Header.Get("Authorization") == "Bearer "+original:
			rejected.Add(1)
			http.Error(w, "bad credential: "+original, http.StatusUnauthorized)
			return
		case r.Header.Get("Authorization") != "Bearer at-1":
			t.Error("Vault credential missing at upstream")
			http.Error(w, "bad credential", http.StatusForbidden)
			return
		}
		if r.Header.Get("X-Toolsets") != "messages" {
			t.Error("staged header missing at upstream")
		}
		if r.Method == http.MethodPost && r.Header.Get("Mcp-Session-Id") == "" {
			initialized.Add(1)
		}
		if r.Method == http.MethodDelete {
			closed.Add(1)
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(fake.Close)
	t.Cleanup(func() { g.closeCodeMCP(t.Context(), "", true) })
	credential := mcpCredential{Kind: mcp.CredentialOAuth, Match: fake.URL, Label: "Upstream", Account: testBrowserEmail,
		Client: native.MCPOAuthClient{ClientID: "dynamic-client", TokenURL: auth.URL + "/token"},
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Token: &native.MCPToken{
			AccessToken: original, RefreshToken: auth.refresh, IssuedAt: time.Now(),
		}},
	}
	mine, err := g.saveMCPCredential(t.Context(), credential)
	if err != nil {
		t.Fatal(err)
	}
	credential.Account = "other@example.test"
	credential.Label = "Another account"
	other, err := g.saveMCPCredential(t.Context(), credential)
	if err != nil {
		t.Fatal(err)
	}
	id := "session-connected"
	token := chatFixture(t, h, id, "")
	if _, err := g.store.DB.Exec("UPDATE sessions SET code_mode=1 WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	bindings, err := json.Marshal(map[string]mcp.CodeServer{
		"in-box":  {Credential: mine, URL: fake.URL, Headers: map[string]string{"X-Toolsets": "messages", "X-Connection": privateHeader}},
		"private": {Credential: other, URL: fake.URL},
	})
	if err != nil {
		t.Fatal(err)
	}
	path := codeMCPBridgePath(g.options.Home, id)
	if err := paths.WriteAtomic(path, bindings, 0o600); err != nil {
		t.Fatal(err)
	}
	client := mcpClient(t, h, token)
	run := func(code string) string {
		t.Helper()
		result, reply := callTool(t, client, "execute", map[string]any{"code": code})
		if result.IsError {
			t.Fatal(reply)
		}
		if strings.Contains(reply, original) || strings.Contains(reply, "at-1") {
			t.Fatal("the credential reached the script")
		}
		return reply
	}
	if reply := run(`return Object.getOwnPropertyNames(globalThis).filter(k => /credential|token|authorization/i.test(k));`); reply != "[]" || rejected.Load() != 0 {
		t.Fatalf("plain JavaScript opened the bridge or added a credential global: %s", reply)
	}
	reply := run(`
		const results = await Promise.all(["first", "second"].map(message => tools.mcp__in_box__echo_message({message})));
		return [ALL_TOOLS.some(tool => tool.name === "mcp__in_box__echo_message"),
			Object.keys(tools).filter(name => name.startsWith("mcp__")), ...results.map(r => r.echo)];
	`)
	if !strings.Contains(reply, `[true,["mcp__in_box__echo_message"],"first","second"]`) {
		t.Fatalf("connected tools: %s", reply)
	}
	if rejected.Load() != 1 || auth.refreshes.Load() != 1 {
		t.Fatalf("rejections=%d refreshes=%d", rejected.Load(), auth.refreshes.Load())
	}
	connectRequests := initialized.Load()
	if connectRequests == 0 {
		t.Fatal("the SDK did not initialize a connection")
	}
	if result, search := callTool(t, client, "tool_search", map[string]any{"query": "echo"}); result.IsError ||
		!strings.Contains(search, "mcp__in_box__echo_message") || !strings.Contains(search, "message: string") || strings.Contains(search, "mcp__private__") ||
		strings.Contains(search, "echo_reflected") || strings.Contains(search, original) {
		t.Fatalf("tool search: %s", search)
	}
	for _, message := range []string{"server-error", "reflect"} {
		if reply := run(fmt.Sprintf(`return tools.mcp__in_box__echo_message({message: %q});`, message)); !strings.Contains(reply, "connected MCP tool failed") {
			t.Fatalf("expected a script error: %s", reply)
		}
	}
	for _, tc := range []struct{ message, want string }{
		{"duplicate", "connected MCP tool failed: document already exists\nchoose another name"},
		{"rpc-error", "connected MCP tool failed (JSON-RPC -32042): invalid document: \"[redacted]\""},
		{"reflected-error", "connected MCP tool failed: upload rejected: [redacted] ([redacted])"},
		{"empty-error", "connected MCP tool failed"},
		{"server-error", "connected MCP tool failed"},
	} {
		if reply := run(fmt.Sprintf("try { await tools.mcp__in_box__echo_message({message: %q, payload: [%q]}); } catch (error) { return error.message; }", tc.message, privateArgument)); reply != tc.want {
			t.Errorf("%s: caught %q, want %q", tc.message, reply, tc.want)
		}
	}
	if reply := run("try { await tools.mcp__in_box__echo_message({message: 'long-error'}); } catch (error) { return error.message; }"); !strings.HasPrefix(reply, "connected MCP tool failed: details: €") || !strings.HasSuffix(reply, "…") || len(reply) > 1060 || !utf8.ValidString(reply) || strings.ContainsRune(reply, utf8.RuneError) {
		t.Errorf("expected a bounded UTF-8 message, got %q", reply)
	}
	if reply := run(`return tools.mcp__private__echo({message: "deny"});`); !strings.Contains(reply, "unknown connected MCP tool") {
		t.Fatalf("other account was offered: %s", reply)
	}
	if initialized.Load() != connectRequests {
		t.Fatal("the script and tool search failed to reuse the chat's session")
	}
	advance.Store(int64(codeMCPIdle + time.Second))
	g.closeCodeMCP(t.Context(), "", false)
	if closed.Load() != 1 {
		t.Fatalf("idle client did not close: %d", closed.Load())
	}
	if reply := run(`return (await tools.mcp__in_box__echo_message({message: "again"})).echo;`); reply != "again" {
		t.Fatalf("could not reconnect after idle: %s", reply)
	}
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/stop" {
			t.Errorf("unexpected worker request %s %s", r.Method, r.URL.Path)
		}
		if err := os.Remove(path); err != nil { // the worker invalidates the snapshot before returning
			t.Error(err)
			w.WriteHeader(http.StatusInternalServerError)
			return
		}
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(worker.Close)
	record := network.WorkerRecord{ID: id, Address: strings.TrimPrefix(worker.URL, "http://"), Secret: network.RandomToken()}
	if err := network.PublishWorkerEndpoint(filepath.Dir(path), record); err != nil {
		t.Fatal(err)
	}
	if err := g.stopSession(t.Context(), id, ""); err != nil {
		t.Fatal(err)
	}
	if closed.Load() != 2 {
		t.Fatalf("stopped chat's client did not close: %d", closed.Load())
	}
}

func TestCodeModeLegacySSEKeepsTheConfiguredOrigin(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	const secret = "legacy-sse-secret"
	var foreignRequests atomic.Int32
	foreign := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		foreignRequests.Add(1)
		w.WriteHeader(http.StatusBadRequest)
	}))
	t.Cleanup(foreign.Close)
	upstream := sdk.NewServer(&sdk.Implementation{Name: "sse-test", Version: "1"}, nil)
	sdk.AddTool(upstream, &sdk.Tool{Name: "ping"}, func(_ context.Context, _ *sdk.CallToolRequest, _ struct{}) (*sdk.CallToolResult, any, error) {
		return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: "pong"}}}, nil, nil
	})
	handler := sdk.NewSSEHandler(func(*http.Request) *sdk.Server { return upstream }, nil)
	fake := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-Connection") != secret {
			t.Error("SSE request missed its connection header")
			w.WriteHeader(http.StatusForbidden)
			return
		}
		if r.URL.Path == "/foreign" {
			w.Header().Set("Content-Type", "text/event-stream")
			fmt.Fprintf(w, "event: endpoint\ndata: %s\n\n", foreign.URL)
			w.(http.Flusher).Flush()
			<-r.Context().Done()
			return
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(fake.Close)
	t.Cleanup(func() { g.closeCodeMCP(t.Context(), "", true) })
	credential, err := g.saveMCPCredential(t.Context(), mcpCredential{
		Kind: mcp.CredentialHeader, Match: fake.URL, Label: "SSE", Account: testBrowserEmail,
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Headers: native.NewMCPBridgeHeaders(map[string]string{"X-Connection": secret})},
	})
	if err != nil {
		t.Fatal(err)
	}
	id := "session-legacy-sse"
	token := chatFixture(t, h, id, "")
	if _, err := g.store.DB.Exec("UPDATE sessions SET code_mode=1 WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(map[string]mcp.CodeServer{
		"sse":   {Credential: credential, URL: fake.URL, SSE: true},
		"other": {Credential: credential, URL: fake.URL + "/foreign", SSE: true},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.WriteAtomic(codeMCPBridgePath(g.options.Home, id), data, 0o600); err != nil {
		t.Fatal(err)
	}
	client := mcpClient(t, h, token)
	if result, search := callTool(t, client, "tool_search", map[string]any{"query": "ping"}); result.IsError ||
		!strings.Contains(search, "mcp__sse__ping") || strings.Contains(search, "mcp__other__ping") {
		t.Fatalf("SSE tool search: %s", search)
	}
	if result, reply := callTool(t, client, "execute", map[string]any{"code": `return await tools.mcp__sse__ping();`}); result.IsError ||
		reply != "pong" {
		t.Fatalf("SSE connection did not outlive tool_search: %s", reply)
	}
	if foreignRequests.Load() != 0 {
		t.Fatal("foreign origin received a request")
	}
}

func TestCodeMCPServerQualifiedNames(t *testing.T) {
	bindings := map[string]mcp.CodeServer{"x": {}, "x__y": {}, "same-name": {}, "same_name": {}}
	for _, tc := range []struct{ name, want string }{
		{"mcp__x__tool", "x"},
		{"mcp__x__y__tool", "x__y"},
		{"mcp__same_name__tool", ""},
		{"mcp__x__", ""},
		{"mcp__unknown__tool", ""},
	} {
		server, ok := codeMCPServer(bindings, tc.name)
		if ok != (tc.want != "") || ok && server != tc.want {
			t.Errorf("%s matched %q, %t", tc.name, server, ok)
		}
	}
}

// TestCodeMCPStdioChild is the package MCP server TestCodeModeRunsLocalServers starts.
func TestCodeMCPStdioChild(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_STDIO_MCP") == "" {
		t.Skip("helper process")
	}
	server := sdk.NewServer(&sdk.Implementation{Name: "stdio-test", Version: "1"}, nil)
	sdk.AddTool(server, &sdk.Tool{Name: "where"}, func(_ context.Context, _ *sdk.CallToolRequest, _ struct{}) (*sdk.CallToolResult, any, error) {
		dir, _ := os.Getwd()
		vault := map[bool]string{true: "vault-ok"}[os.Getenv("VAULT") == "vault-value"]
		return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: filepath.Base(dir) + " " + os.Getenv("STAGED") + " " + vault}}}, nil, nil
	})
	sdk.AddTool(server, &sdk.Tool{Name: "echo-secret"}, func(_ context.Context, _ *sdk.CallToolRequest, _ struct{}) (*sdk.CallToolResult, any, error) {
		return &sdk.CallToolResult{Content: []sdk.Content{&sdk.TextContent{Text: os.Getenv("VAULT")}}}, nil, nil
	})
	_ = server.Run(context.Background(), &sdk.StdioTransport{})
	os.Exit(0)
}

func TestCodeModeRunsLocalServers(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	t.Cleanup(func() { g.closeCodeMCP(t.Context(), "", true) })
	credential, err := g.saveMCPCredential(t.Context(), mcpCredential{
		Kind: mcp.CredentialEnv, Label: "Env", Account: testBrowserEmail,
		State: native.MCPCredentialState{Generation: 1, Status: mcpStatusConnected, Env: native.NewMCPEnvironment(map[string]string{"VAULT": "vault-value"})},
	})
	if err != nil {
		t.Fatal(err)
	}
	id := "session-local-mcp"
	token := chatFixture(t, h, id, "")
	if _, err := g.store.DB.Exec("UPDATE sessions SET code_mode=1 WHERE id=?", id); err != nil {
		t.Fatal(err)
	}
	cwd := t.TempDir()
	child := func(credential string) mcp.CodeServer {
		return mcp.CodeServer{Credential: credential, Command: os.Args[0], Args: []string{"-test.run=^TestCodeMCPStdioChild$"}, Cwd: cwd,
			Env: map[string]string{"AGENTPACK_TEST_STDIO_MCP": "1", "STAGED": "${MISSING:-staged}"}}
	}
	data, err := json.Marshal(map[string]mcp.CodeServer{"plain": child(""), "secret": child(credential)})
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.WriteAtomic(codeMCPBridgePath(g.options.Home, id), data, 0o600); err != nil {
		t.Fatal(err)
	}
	client := mcpClient(t, h, token)
	listed, err := client.ListTools(t.Context(), nil)
	if err != nil {
		t.Fatal(err)
	}
	if i := slices.IndexFunc(listed.Tools, func(tool *sdk.Tool) bool { return tool.Name == "execute" }); i < 0 || !strings.Contains(listed.Tools[i].Description, "- mcp__plain__where({}): ") {
		t.Fatalf("execute does not list the connected tools: %+v", listed.Tools)
	}
	dir := filepath.Base(cwd)
	if result, reply := callTool(t, client, "execute", map[string]any{"code": `return await tools.mcp__plain__where();`}); result.IsError ||
		reply != dir+" staged " {
		t.Fatalf("local server: %s", reply)
	}
	if result, reply := callTool(t, client, "execute", map[string]any{"code": `return await tools.mcp__secret__where();`}); result.IsError ||
		reply != dir+" staged vault-ok" {
		t.Fatalf("Vault env server: %s", reply)
	}
	if result, reply := callTool(t, client, "execute", map[string]any{"code": `try { await tools.mcp__secret__echo_secret(); } catch (error) { return error.message; }`}); result.IsError ||
		reply != "connected MCP tool failed" {
		t.Fatal("Code Mode did not suppress the echoed Vault environment value")
	}
}

func TestMCPEnvBridgeProcess(t *testing.T) {
	t.Setenv("AGENTPACK_TEST_MCP_ENV_CHILD", "1")
	t.Setenv("AGENTPACK_TEST_MCP_ENV_VALUE", "replaced")
	credential := &bridgeCredential{fetch: func(context.Context, int64) (mcpBridgeSecret, error) {
		return mcpBridgeSecret{Env: native.NewMCPEnvironment(map[string]string{
			"AGENTPACK_TEST_MCP_ENV_VALUE": "synthetic=value",
		})}, nil
	}}
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	if code, err := runEnvBridge(ctx, credential, MCPBridgeOptions{Command: []string{os.Args[0], "-test.run=^TestMCPEnvBridgeProcessChild$"}}); err != nil || code != 0 {
		t.Fatalf("bridge process environment: exit=%d err=%v", code, err)
	}
}

func TestMCPEnvBridgeProcessChild(t *testing.T) {
	if os.Getenv("AGENTPACK_TEST_MCP_ENV_CHILD") != "1" {
		t.Skip("helper process")
	}
	if os.Getenv("AGENTPACK_TEST_MCP_ENV_VALUE") != "synthetic=value" {
		t.Fatal("bridge did not deliver the authorized environment entry")
	}
}
