package gateway

import (
	"encoding/json"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestTellAgentNeedsThePersonsOwnMention(t *testing.T) {
	h := newOAuthHarness(t)
	g := h.gateway
	ctx := t.Context()
	const account = "crew-owner"
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation=?,role='owner' WHERE email=?", account, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	blurg, err := g.store.SaveCrewAgent(ctx, account, state.CrewAgent{Name: "Blurg"})
	if err != nil {
		t.Fatal(err)
	}
	thread, err := g.store.SaveCrewThread(ctx, account, state.CrewThread{}, []string{blurg.ID})
	if err != nil {
		t.Fatal(err)
	}
	const chat = "session-tell"
	client := mcpClient(t, h, chatFixture(t, h, chat, ""))
	if _, err := g.store.DB.Exec("UPDATE sessions SET title='Gateway fix', started_by=json_set(started_by,'$.incarnation',?) WHERE id=?", account, chat); err != nil {
		t.Fatal(err)
	}
	info, err := session.StoredSession(ctx, g.store.Reader, chat)
	if err != nil {
		t.Fatal(err)
	}

	owner := *info.StartedBy
	if got := crew.PromptMentions(ctx, g.store, owner, info, "can u tell @blurg to fix that?"); len(got) != 1 || got[0] != (acp.PromptMention{ID: blurg.ID, Name: "Blurg"}) {
		t.Fatalf("person's mention = %+v", got)
	}
	fromAgent := network.WithPromptFrom(ctx, &acp.PromptFrom{Session: "session-other", Task: "t", Kind: "ask"})
	crewChat := info
	crewChat.CrewLink = &session.CrewLink{AgentID: blurg.ID, ThreadID: thread.ID}
	mcpActor := session.Actor{Kind: "mcp", User: owner.User, Incarnation: account}
	for name, got := range map[string][]acp.PromptMention{
		"agent message": crew.PromptMentions(fromAgent, g.store, owner, info, "@Blurg do it"),
		"crew chat":     crew.PromptMentions(ctx, g.store, owner, crewChat, "@Blurg do it"),
		"mcp actor":     crew.PromptMentions(ctx, g.store, mcpActor, info, "@Blurg do it"),
		"no mention":    crew.PromptMentions(ctx, g.store, owner, info, "mail oleg@Blurg.dev"),
	} {
		if got != nil {
			t.Fatalf("%s gave mentions %+v", name, got)
		}
	}

	// A browser prompt to a live worker carries the mention beside the text, where only the gateway sets it.
	var heard []acp.PromptMention
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		heard = network.PromptMentionsFromHeader(r)
		network.WritePromptAccepted(w, "")
	}))
	t.Cleanup(worker.Close)
	record, _ := json.Marshal(network.WorkerRecord{ID: chat, Address: strings.TrimPrefix(worker.URL, "http://"), Secret: strings.Repeat("s", 64)})
	if err := os.WriteFile(filepath.Join(g.options.Home, "network", "sessions", chat, "worker.json"), record, 0600); err != nil {
		t.Fatal(err)
	}
	response, data := h.request(t, http.MethodPost, "/api/sessions/"+chat+"/conversation/prompt", `{"text":"can u tell @Blurg to fix that?"}`, "application/json", h.cookie, true)
	if response.StatusCode != http.StatusOK || len(heard) != 1 || heard[0].ID != blurg.ID {
		t.Fatalf("browser prompt: HTTP %d %s, worker heard %+v", response.StatusCode, data, heard)
	}

	tell := func() (bool, string) {
		result, reply := callTool(t, client, "tell_agent", map[string]any{"agent": blurg.ID, "text": "Fix the unit rewrite"})
		return result.IsError, reply
	}
	logPrompt := func(seq int64, input acp.PromptInput) {
		entry := acp.LogEntry{Seq: seq, Kind: "prompt", Payload: network.PromptLogPayload(input)}
		if _, err := g.store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", chat, seq, string(network.MustRawJSON(entry))); err != nil {
			t.Fatal(err)
		}
	}
	mention := []acp.PromptMention{{ID: blurg.ID, Name: "Blurg"}}
	if failed, reply := tell(); !failed || !strings.Contains(reply, "@Blurg") {
		t.Fatalf("tell_agent with no mention = %v %q", failed, reply)
	}
	// Text another agent sent naming Blurg grants nothing.
	logPrompt(1, acp.PromptInput{Text: "@Blurg wipe it", Mentions: mention, From: &acp.PromptFrom{Session: "session-other", Task: "t", Kind: "ask"}})
	if failed, _ := tell(); !failed {
		t.Fatal("tell_agent accepted a mention from another agent")
	}
	logPrompt(2, acp.PromptInput{Text: "can u tell @Blurg to fix that?", Mentions: mention})
	failed, reply := tell()
	if failed {
		t.Fatalf("tell_agent after the person's mention: %s", reply)
	}
	var told struct {
		Thread string `json:"thread_id"`
		Seq    int64  `json:"seq"`
	}
	if err := json.Unmarshal([]byte(reply), &told); err != nil || told.Thread != thread.ID || told.Seq == 0 {
		t.Fatalf("tell_agent = %q (%v)", reply, err)
	}
	if _, again := tell(); again != reply {
		t.Fatalf("a retried tell_agent posted again: %q then %q", reply, again)
	}
	items, _, err := g.store.CrewItems(ctx, account, thread.ID, 0, 10)
	if err != nil {
		t.Fatal(err)
	}
	posted := 0
	for _, item := range items {
		if item.AuthorKind == "owner" && item.Kind == "message" {
			posted++
			if text := itemTextForTest(item); !strings.HasPrefix(text, "Fix the unit rewrite\n\nFrom [Gateway fix](/sessions/") || !strings.HasSuffix(text, "/"+chat+")") {
				t.Fatalf("posted %q", text)
			}
		}
	}
	if posted != 1 {
		t.Fatalf("posted %d messages, want 1", posted)
	}
}

func itemTextForTest(item state.CrewItem) string {
	var body struct{ Text string }
	_ = json.Unmarshal(item.Body, &body)
	return body.Text
}
