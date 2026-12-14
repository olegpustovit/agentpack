package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"slices"
	"strings"
	"testing"

	sdkacp "github.com/coder/acp-go-sdk"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// fakeHost stands in for the gateway: no REST API, no browser login, one origin.
type fakeHost struct{}

func (fakeHost) ServeAPI(w http.ResponseWriter, r *http.Request, _ string) { http.NotFound(w, r) }
func (fakeHost) ServePrompt(w http.ResponseWriter, r *http.Request)        { http.NotFound(w, r) }
func (fakeHost) RemoveStartingPrompt(context.Context, string, string) (bool, error) {
	return false, nil
}
func (fakeHost) Emit(string)                        {}
func (fakeHost) CaughtUp() bool                     { return true }
func (fakeHost) ResumePending(string) bool          { return false }
func (fakeHost) Changes() (<-chan struct{}, func()) { return nil, func() {} }
func (fakeHost) Sessions(context.Context, string, bool) ([]session.SessionInfo, error) {
	return nil, nil
}
func (fakeHost) Origin(*http.Request) string { return testOrigin }
func (fakeHost) ClientKey(r *http.Request) (string, bool) {
	host, _, _ := net.SplitHostPort(r.RemoteAddr)
	return host, false
}
func (fakeHost) BrowserLogin(*http.Request) (string, bool) { return "", false }
func (fakeHost) BeginCellTool(context.Context, string, network.CellToolStart) func(json.RawMessage, error) {
	return nil
}
func (fakeHost) LogCellScript(context.Context, string, network.CellScriptUpdate) bool { return false }

func (fakeHost) Exec(context.Context, string, network.ExecRequest) (network.ExecResult, error) {
	return network.ExecResult{}, errors.New("no exec in tests")
}

const testOrigin = "http://127.0.0.1:7420"

func testServer(t *testing.T) *Server {
	t.Helper()
	store, err := state.Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	m, err := New(store, t.TempDir(), testOrigin, fakeHost{})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestAgentNamesFollowHarnessTargets(t *testing.T) {
	var names []string
	for _, agent := range mcpAgents() {
		names = append(names, string(agent))
	}
	if !slices.Equal(names, []string{"claude", "agent", "codex", "opencode", "grok", "agy", "omp"}) {
		t.Fatal("agent names drifted from harness targets", names)
	}
}

func TestMCPResponseBodyIsByteBounded(t *testing.T) {
	w := &mcpResponse{header: make(http.Header)}
	chunk := make([]byte, 1024)
	for range 4096 {
		if n, err := w.Write(chunk); err != nil || n != len(chunk) {
			t.Fatalf("premature limit: %d %v", n, err)
		}
	}
	if n, err := w.Write([]byte{1}); err == nil || n != 0 || !w.tooLarge || w.body.Len() != 4<<20 {
		t.Fatalf("response unbounded: %d %v %d", n, err, w.body.Len())
	}
	if w.status != http.StatusOK {
		t.Fatalf("default response status: %d", w.status)
	}
}

func TestMCPResultsStayUnderOneMegabyte(t *testing.T) {
	handler := testServer(t).guardToolCalls(func(context.Context, string, mcp.Request) (mcp.Result, error) {
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: strings.Repeat("x", mcpResultLimit)}}}, nil
	})
	result, err := handler(t.Context(), "tools/call", nil)
	if err != nil || !result.(*mcp.CallToolResult).IsError {
		t.Fatalf("oversized result passed: %v", err)
	}
	var entries []acp.LogEntry
	for i := range 2 * network.TranscriptItems {
		entries = append(entries, acp.LogEntry{Seq: int64(i + 1), Kind: "prompt", Payload: json.RawMessage(`{"text":{"text":"` + strings.Repeat("y", 4096) + `"}}`)})
	}
	items, next := network.Transcript(entries)
	data, _ := json.Marshal(items)
	if next == "" || len(data) > mcpResultLimit/2 || items[len(items)-1].Seq != mustInt(t, next) {
		t.Fatalf("transcript page unbounded: %d items, %d bytes, next %q", len(items), len(data), next)
	}
	sessions := make([]int, 120)
	first, cursor, _ := page(sessions, "")
	second, last, _ := page(sessions, cursor)
	third, end, _ := page(sessions, last)
	if len(first) != mcpPageSize || len(second) != mcpPageSize || len(third) != 20 || end != "" {
		t.Fatal("paging", len(first), len(second), len(third), end)
	}
}

func mustInt(t *testing.T, value string) int64 {
	var n int64
	if err := json.Unmarshal([]byte(value), &n); err != nil {
		t.Fatal(err)
	}
	return n
}

func TestTranscriptItemsAreTyped(t *testing.T) {
	entries := []acp.LogEntry{
		{Seq: 1, Kind: "prompt", Payload: json.RawMessage(`{"text":{"text":"Run the tests"}}`)},
		{Seq: 2, Kind: "agent_message_chunk", Payload: json.RawMessage(`{"text":{"text":"On "}}`)},
		{Seq: 3, Kind: "agent_message_chunk", Payload: json.RawMessage(`{"text":{"text":"it."}}`)},
		{Seq: 4, Kind: "tool_call", Payload: json.RawMessage(`{"toolCallId":"t1","title":"Bash","status":"pending"}`)},
		{Seq: 5, Kind: "tool_call_update", Payload: json.RawMessage(`{"toolCallId":"t1","status":"completed"}`)},
		{Seq: 6, Kind: "permission_request", Payload: json.RawMessage(`{"requestId":"p1","summary":"go test","options":[{"id":"a","label":"Allow","kind":"allow_once"},{"id":"x","label":"Odd","kind":"novel"}]}`)},
		{Seq: 7, Kind: "usage_update", Payload: json.RawMessage(`{}`)},
		{Seq: 8, Kind: "elicitation", Payload: json.RawMessage(`{"elicitationId":"e1","prompt":"Tone?","choices":["Direct"]}`)},
	}
	items, next := network.Transcript(entries)
	kinds := []string{}
	for _, item := range items {
		kinds = append(kinds, item.Kind)
	}
	if next != "" || !slices.Equal(kinds, []string{"prompt", "message", "tool", "permission", "question"}) {
		t.Fatal(kinds, next)
	}
	if items[1].Text != "On it." || items[1].Seq != 3 || items[2].Status != "completed" || items[2].Text != "Bash" {
		t.Fatalf("merge: %+v %+v", items[1], items[2])
	}
	if options := items[3].Options; options[0].Decision != sdkacp.PermissionOptionKindAllowOnce || options[1].Decision != "" {
		t.Fatalf("decisions: %+v", options)
	}
	url, ok := network.TranscriptItem(acp.LogEntry{Kind: "elicitation", Payload: json.RawMessage(`{"elicitationId":"e2","prompt":"Connect Artifacts","url":"https://chatgpt.com/apps/x"}`)})
	if !ok || url.Text != "Connect Artifacts https://chatgpt.com/apps/x" || len(url.Options) != 2 || url.Options[1].ID != "decline" {
		t.Fatalf("URL question: %+v", url)
	}
}

func (fakeHost) CodeMCPTools(context.Context) ([]*mcp.Tool, error) { return nil, nil }

func (fakeHost) CallCodeMCPTool(context.Context, string, json.RawMessage) (json.RawMessage, error) {
	return nil, errors.New("unknown connected MCP tool")
}

type chatOptionsHost struct {
	fakeHost
	start json.RawMessage
}

func (h *chatOptionsHost) ServeAPI(w http.ResponseWriter, r *http.Request, _ string) {
	switch {
	case r.Method == "GET" && r.URL.Path == "/api/agent-snapshot":
		_, _ = w.Write([]byte(`{"config":{"model":"fixture"}}`))
	case r.Method == "POST" && r.URL.Path == "/api/sessions":
		if err := json.NewDecoder(r.Body).Decode(&h.start); err != nil {
			http.Error(w, "invalid start request", http.StatusBadRequest)
			return
		}
		_, _ = w.Write([]byte(`{"id":"session-started"}`))
	default:
		h.fakeHost.ServeAPI(w, r, "")
	}
}

func TestMCPGitIdentityOptionsAndOverride(t *testing.T) {
	m := testServer(t)
	host := &chatOptionsHost{}
	m.host = host
	const account = "owner@example.com"
	const other = "other@example.com"
	if _, err := m.store.DB.ExecContext(t.Context(), "INSERT INTO users(email) VALUES (?), (?)", account, other); err != nil {
		t.Fatal(err)
	}
	for _, identity := range []state.GitIdentity{
		{
			ID: "id-work", Account: account, Label: "Work", Email: "work@example.com", Name: "Work User",
			Secret: native.GitIdentitySecret{SSHPrivate: native.NewSSHPrivateKey("fixture-private"), SSHPublic: "fixture-public", GHToken: native.NewGitHubToken("fixture-token")},
		},
		{ID: "id-other", Account: other, Label: "Other", Email: "other@example.com"},
	} {
		if err := m.store.Credentials().InsertGitIdentity(t.Context(), identity); err != nil {
			t.Fatal(err)
		}
	}
	ctx := session.WithActor(t.Context(), session.Actor{Kind: "mcp", User: account})
	options := m.stdCat.entries[m.stdCat.byName["list_chat_options"]]
	start := m.stdCat.entries[m.stdCat.byName["start_session"]]
	if start.input.Properties["git_identity"] == nil || slices.Contains(start.input.Required, "git_identity") {
		t.Fatal("start_session must advertise an optional Git identity")
	}
	properties := options.output.Properties["identities"].Items.Properties
	if len(properties) != 3 || properties["id"] == nil || properties["label"] == nil || properties["email"] == nil {
		t.Fatalf("unexpected identity schema properties: %v", properties)
	}

	optionsInput := json.RawMessage(`{"directory":"/project","agent":"codex"}`)
	got, err := options.call(ctx, optionsInput)
	const want = `{"config":{"model":"fixture"},"identities":[{"id":"id-work","label":"Work","email":"work@example.com"}]}`
	if err != nil || string(got) != want {
		t.Fatalf("list_chat_options = %s (%v), want %s", got, err, want)
	}
	if _, err := m.store.DB.ExecContext(ctx, "UPDATE users SET disabled=1 WHERE email=?", account); err != nil {
		t.Fatal(err)
	}
	got, err = options.call(ctx, optionsInput)
	if err != nil || string(got) != `{"config":{"model":"fixture"},"identities":[]}` {
		t.Fatalf("list_chat_options with disabled account = %s (%v)", got, err)
	}

	for _, want := range []string{"", `""`, `"id-work"`} {
		input := `{"directory":"/project","agent":"codex"`
		if want != "" {
			input += `,"git_identity":` + want
		}
		if _, err := start.call(ctx, json.RawMessage(input+"}")); err != nil {
			t.Fatal(err)
		}
		var body map[string]json.RawMessage
		if err := json.Unmarshal(host.start, &body); err != nil {
			t.Fatal(err)
		}
		if got := string(body["git_identity"]); got != want {
			t.Errorf("forwarded git_identity = %q, want %q", got, want)
		}
	}
}
