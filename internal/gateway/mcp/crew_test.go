package mcp

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
)

func TestCrewMCPIsolationAndBinding(t *testing.T) {
	m := testServer(t)
	binding := crew.Binding{AccountID: "incarnation-1", ThreadID: "thread", AgentID: "agent", TurnID: "turn", Attempt: 1}
	host := &crewTestHost{current: binding}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	access, revoke, err := m.OpenCrewTurn(ctx, binding, host)
	if err != nil {
		t.Fatal(err)
	}
	defer revoke()
	if access.Binding != binding || access.URL != testOrigin+crew.MCPPath || !strings.HasPrefix(access.Token, crew.TokenPrefix) {
		t.Fatal("unexpected crew ingress")
	}
	call := func(path, token, body string, forwarded bool) *httptest.ResponseRecorder {
		t.Helper()
		r := httptest.NewRequestWithContext(t.Context(), http.MethodPost, testOrigin+path, strings.NewReader(body))
		r.RemoteAddr = "127.0.0.1:2345"
		r.Header.Set("Content-Type", "application/json")
		r.Header.Set("Accept", "application/json, text/event-stream")
		r.Header.Set("MCP-Protocol-Version", "2025-11-25")
		r.Header.Set("Authorization", "Bearer "+token)
		if forwarded {
			r.Header.Set("X-Forwarded-Proto", "https")
		}
		w := httptest.NewRecorder()
		m.ServeHTTP(w, r)
		return w
	}
	list := `{"jsonrpc":"2.0","id":1,"method":"tools/list"}`
	recall := `{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"recall","arguments":{"query":"test"}}}`
	execute := `{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"execute","arguments":{}}}`
	w := call(crew.MCPPath, access.Token, list, false)
	var catalog struct {
		Result struct {
			Tools []struct{ Name string }
		}
	}
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &catalog) != nil {
		t.Fatalf("crew catalog: %d %s", w.Code, w.Body)
	}
	var names []string
	for _, tool := range catalog.Result.Tools {
		names = append(names, tool.Name)
		if _, ok := m.stdCat.byName[tool.Name]; ok {
			t.Fatalf("crew tool %q is in the ordinary catalog", tool.Name)
		}
		if _, ok := m.codeCat.byName[tool.Name]; ok {
			t.Fatalf("crew tool %q is available to code mode", tool.Name)
		}
	}
	slices.Sort(names)
	if !slices.Equal(names, []string{"ask_agent", "ask_owner", "forget", "handoff", "recall", "remember", "save_skill", "start_build", "update_charter"}) {
		t.Fatalf("crew catalog = %v", names)
	}
	if w := call(crew.MCPPath, access.Token, recall, false); w.Code != 200 || !strings.Contains(w.Body.String(), "recalled") || host.calls != 1 {
		t.Fatalf("crew call did not dispatch: %d %s", w.Code, w.Body)
	}
	charter := `{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"update_charter","arguments":{"handles":[]}}}`
	if w := call(crew.MCPPath, access.Token, charter, false); w.Code != 200 || !strings.Contains(w.Body.String(), crew.ErrCharterOwnerTrigger.Error()) {
		t.Fatalf("crew charter refusal: %d %s", w.Code, w.Body)
	}
	if w := call(crew.MCPPath, access.Token, execute, false); w.Code != 200 || !strings.Contains(w.Body.String(), "error") || host.calls != 1 {
		t.Fatalf("ordinary execute leaked to crew: %d %s", w.Code, w.Body)
	}
	for _, req := range []struct {
		path, token string
		forwarded   bool
	}{
		{"/mcp", access.Token, false},
		{"/mcp", access.Token, true},
		{"/mcp/crew/", access.Token, false},
		{"/oauth/token", access.Token, false},
		{crew.MCPPath, "session-generic.secret", false},
		{crew.MCPPath, "oauth-access-token", false},
		{crew.MCPPath, access.Token, true},
	} {
		if w := call(req.path, req.token, execute, req.forwarded); w.Code != http.StatusUnauthorized {
			t.Fatalf("credential crossed ingress at %s: %d %s", req.path, w.Code, w.Body)
		}
	}
	r := httptest.NewRequest(http.MethodPost, testOrigin+"/mcp", nil)
	r.Header.Set("Authorization", "Bearer "+access.Token)
	if m.Authenticate(r) != nil || m.mcpForRequest(r) != nil {
		t.Fatal("crew credential reached ordinary auth or catalog fallback")
	}
	for _, field := range []func(*crew.Binding){
		func(b *crew.Binding) { b.AccountID = "recreated-account" },
		func(b *crew.Binding) { b.ThreadID = "other-thread" },
		func(b *crew.Binding) { b.AgentID = "other-agent" },
		func(b *crew.Binding) { b.TurnID = "other-turn" },
		func(b *crew.Binding) { b.Attempt++ },
	} {
		host.current = binding
		field(&host.current)
		if w := call(crew.MCPPath, access.Token, recall, false); w.Code != http.StatusUnauthorized {
			t.Fatalf("stale binding accepted: %+v", host.current)
		}
	}
	host.current = binding
	cancel()
	if w := call(crew.MCPPath, access.Token, recall, false); w.Code != http.StatusUnauthorized || host.calls != 1 {
		t.Fatalf("canceled grant accepted: %d %s", w.Code, w.Body)
	}
	revoke()
	if w := call(crew.MCPPath, access.Token, recall, false); w.Code != http.StatusUnauthorized || host.calls != 1 {
		t.Fatalf("revoked grant accepted: %d %s", w.Code, w.Body)
	}
}

type crewTestHost struct {
	current crew.Binding
	calls   int
}

func (h *crewTestHost) ValidateCrewTurn(_ context.Context, binding crew.Binding) bool {
	return binding == h.current
}

func (h *crewTestHost) CallCrewTool(ctx context.Context, binding crew.Binding, tool string, in json.RawMessage) (json.RawMessage, error) {
	if h.ValidateCrewTurn(ctx, binding) && tool == "update_charter" && string(in) == `{"handles":[]}` {
		return nil, crew.ErrCharterOwnerTrigger
	}
	if !h.ValidateCrewTurn(ctx, binding) || tool != "recall" || string(in) != `{"query":"test"}` {
		return nil, context.Canceled
	}
	h.calls++
	return json.RawMessage(`{"recalled":[]}`), nil
}

func TestCrewMCPSDKRefusalsAreContentFree(t *testing.T) {
	m := testServer(t)
	binding := crew.Binding{AccountID: "owner", ThreadID: "thread", AgentID: "agent", TurnID: "turn", Attempt: 1}
	host := &crewTestHost{current: binding}
	access, revoke, err := m.OpenCrewTurn(t.Context(), binding, host)
	if err != nil {
		t.Fatal(err)
	}
	defer revoke()
	for _, tc := range []struct {
		accept, body, reason string
		status               int
	}{
		{"text/plain", `{"jsonrpc":"2.0","id":1,"method":"tools/list"}`, "crew_sdk_http_refused", http.StatusBadRequest},
		{"application/json, text/event-stream", `{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"recall","arguments":{"query":{"private-value":1}}}}`, "crew_sdk_tool_refused", http.StatusOK},
		{"application/json, text/event-stream", `{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"private-tool","arguments":{}}}`, "crew_sdk_rpc_refused", http.StatusOK},
	} {
		queue := obs.NewQueue()
		ctx := obs.WithSink(t.Context(), queue, obs.Metadata{})
		r := httptest.NewRequestWithContext(ctx, http.MethodPost, access.URL, strings.NewReader(tc.body))
		r.RemoteAddr = "127.0.0.1:2345"
		r.Header.Set("Authorization", "Bearer "+access.Token)
		r.Header.Set("Content-Type", "application/json")
		r.Header.Set("Accept", tc.accept)
		w := httptest.NewRecorder()
		m.ServeHTTP(w, r)
		var event obs.Event
		select {
		case event = <-queue.Events:
		default:
			t.Fatal("SDK refusal was not recorded")
		}
		data, err := json.Marshal(event.Attrs)
		if err != nil || w.Code != tc.status || event.Status != w.Code || event.Level != "error" || !strings.Contains(string(data), tc.reason) ||
			strings.Contains(string(data), "private-") || strings.Contains(string(data), access.Token) || host.calls != 0 {
			t.Fatalf("response %d %q diagnostics %s (%v)", w.Code, w.Body, data, err)
		}
	}
}
