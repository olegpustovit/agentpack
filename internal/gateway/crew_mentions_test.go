package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/jsonschema-go/jsonschema"
	"tailscale.com/client/local"

	"github.com/olegpustovit/agentpack/internal/acp"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	gatewaymcp "github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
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

	listed, err := client.ListTools(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	var schema jsonschema.Schema
	for _, tool := range listed.Tools {
		if tool.Name == "tell_agent" {
			if err := json.Unmarshal(network.MustRawJSON(tool.InputSchema), &schema); err != nil {
				t.Fatal(err)
			}
			break
		}
	}
	if len(schema.Properties) != 2 || schema.Properties["agent"] == nil || schema.Properties["text"] == nil {
		t.Fatalf("tell_agent schema fields = %v", schema.Properties)
	}
	resolved, err := schema.Resolve(nil)
	if err != nil {
		t.Fatal(err)
	}
	var example map[string]any
	if err := json.Unmarshal(network.MustRawJSON(runtimecrew.TellAgentInput{Agent: blurg.ID, Text: "Write the whole message here"}), &example); err != nil {
		t.Fatal(err)
	}
	if err := resolved.Validate(example); err != nil {
		t.Fatalf("guidance example does not validate: %v", err)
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

func TestTellAgentOfflineMeshDelivery(t *testing.T) {
	ctx := t.Context()
	source := newOAuthHarness(t)
	g := source.gateway
	owner, peer := registryGateway(t, "remote", "source")
	const account, chat = "crew-owner", "session-tell-peer"
	if err := g.store.BindNode(ctx, "source"); err != nil {
		t.Fatal(err)
	}
	for _, gateway := range []*Gateway{g, owner} {
		if _, err := gateway.store.DB.Exec("UPDATE users SET incarnation=?,role='owner' WHERE email=?", account, testBrowserEmail); err != nil {
			t.Fatal(err)
		}
	}
	agent, err := owner.store.SaveCrewAgent(ctx, account, state.CrewAgent{Name: "Blurg"})
	if err != nil {
		t.Fatal(err)
	}
	thread, err := owner.store.SaveCrewThread(ctx, account, state.CrewThread{}, []string{agent.ID})
	if err != nil {
		t.Fatal(err)
	}
	if err := pullRegistry(t, g, peer); err != nil {
		t.Fatal(err)
	}
	if err := mesh.WriteSharingConfig(g.store, mesh.SharingConfig{Enabled: true, Allow: []string{"remote"}}); err != nil {
		t.Fatal(err)
	}
	var online atomic.Bool
	var forwarded atomic.Int32
	receiver := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-Agentpack-User") != testBrowserEmail || r.Header.Get("X-Agentpack-Incarnation") != account || r.Header.Get("X-Agentpack-Agent") != "claude" {
			t.Error("the forwarded post lost its authenticated actor")
		}
		response := httptest.NewRecorder()
		peer.Config.Handler.ServeHTTP(response, r)
		if forwarded.Add(1) == 1 && response.Code == http.StatusOK {
			// An upstream timeout after commit must still replay against the receiving route.
			w.WriteHeader(http.StatusGatewayTimeout)
			return
		}
		w.WriteHeader(response.Code)
		_, _ = w.Write(response.Body.Bytes())
	}))
	t.Cleanup(receiver.Close)
	tailnet := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		fmt.Fprintf(w, `{"BackendState":"Running","Self":{"ID":"source"},"Peer":{"nodekey:%s":{"ID":"remote","Online":true,"TailscaleIPs":["100.64.0.2"]}}}`, strings.Repeat("1", 64))
	}))
	t.Cleanup(tailnet.Close)
	var dialer net.Dialer
	mesh.Tailscale = local.Client{UseSocketOnly: true, Dial: func(ctx context.Context, _, _ string) (net.Conn, error) {
		return dialer.DialContext(ctx, "tcp", tailnet.Listener.Addr().String())
	}}
	transport := mesh.MutationTransport
	isolated := transport.Clone()
	isolated.DialContext = func(ctx context.Context, _, addr string) (net.Conn, error) {
		if addr != net.JoinHostPort("100.64.0.2", mesh.Port) || !online.Load() {
			return nil, &net.OpError{Op: "dial", Err: errors.New("test peer unavailable")}
		}
		return dialer.DialContext(ctx, "tcp", receiver.Listener.Addr().String())
	}
	mesh.MutationTransport = isolated
	t.Cleanup(func() {
		isolated.CloseIdleConnections()
		mesh.MutationTransport, mesh.Tailscale = transport, noTailscale()
	})

	client := mcpClient(t, source, chatFixture(t, source, chat, ""))
	if _, err := g.store.DB.Exec(`UPDATE sessions SET started_by=json_set(started_by,'$.incarnation',?,'$.kind','peer','$.account',json('true'),'$.stable_node_id','chat-starter') WHERE id=?`, account, chat); err != nil {
		t.Fatal(err)
	}
	input := acp.PromptInput{QueueID: "mention", Text: "tell @Blurg to check this", Mentions: []acp.PromptMention{{ID: agent.ID, Name: agent.Name}}}
	logMention := func(seq int, kind string) {
		t.Helper()
		entry := acp.LogEntry{Seq: int64(seq), Kind: kind, Payload: network.PromptLogPayload(input)}
		if _, err := g.store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", chat, seq, string(network.MustRawJSON(entry))); err != nil {
			t.Fatal(err)
		}
	}
	tell := func() (status string, seq int64) {
		t.Helper()
		result, reply := callTool(t, client, "tell_agent", map[string]any{"agent": agent.ID, "text": "Check the message"})
		var out struct {
			Thread  string `json:"thread_id"`
			Status  string `json:"status"`
			Seq     int64  `json:"seq"`
			Message string `json:"message"`
		}
		if result.IsError || json.Unmarshal([]byte(reply), &out) != nil || out.Thread != thread.ID || out.Status == "queued" && !strings.Contains(out.Message, "reconnects") {
			t.Fatalf("tell_agent = %s", reply)
		}
		return out.Status, out.Seq
	}
	logMention(1, "queued_prompt")
	if status, seq := tell(); status != "queued" || seq != 0 {
		t.Fatalf("offline tell_agent = %q %d", status, seq)
	}
	logMention(2, "prompt")
	if status, seq := tell(); status != "queued" || seq != 0 {
		t.Fatalf("retried offline tell_agent = %q %d", status, seq)
	}

	// A fresh server and database handle can deliver the already accepted message.
	reopened, err := state.Open(g.options.Home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = reopened.Close() })
	restarted, err := gatewaymcp.New(reopened, g.options.Home, g.origin.String(), g)
	if err != nil {
		t.Fatal(err)
	}
	online.Store(true)
	retryCtx, cancel := context.WithCancel(ctx)
	done := make(chan struct{})
	go func() {
		defer close(done)
		restarted.RunTasks(retryCtx, 20*time.Millisecond)
	}()
	t.Cleanup(func() { cancel(); <-done })
	deadline := time.Now().Add(5 * time.Second)
	var seq int64
	woke := false
	for time.Now().Before(deadline) {
		if !woke && forwarded.Load() == 1 {
			restarted.WakeTellPosts()
			woke = true
		}
		if err := reopened.Reader.QueryRow("SELECT seq FROM crew_tell_posts").Scan(&seq); err == nil && seq > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if seq == 0 || forwarded.Load() != 2 {
		t.Fatalf("reconnect delivery: receipt seq=%d, forwarded %d requests", seq, forwarded.Load())
	}
	if status, again := tell(); status != "posted" || again != seq {
		t.Fatalf("retried delivered tell_agent = %q %d", status, again)
	}
	items, _, err := owner.store.CrewItems(ctx, account, thread.ID, 0, 10)
	if err != nil || len(items) != 1 || items[0].Seq != seq || !strings.HasPrefix(itemTextForTest(items[0]), "Check the message\n\nFrom ") || forwarded.Load() != 2 {
		t.Fatalf("expected one delivered item after retries, got %d items and %d forwards (%v)", len(items), forwarded.Load(), err)
	}

	online.Store(false)
	isolated.CloseIdleConnections()
	result, reply := callTool(t, client, "tell_agent", map[string]any{"agent": agent.ID, "text": "Check a second message"})
	if result.IsError || !strings.Contains(reply, `"status":"queued"`) {
		t.Fatalf("second offline tell_agent = %s", reply)
	}
	if _, err := g.store.DB.Exec("UPDATE users SET disabled=1 WHERE incarnation=?", account); err != nil {
		t.Fatal(err)
	}
	online.Store(true)
	restarted.WakeTellPosts()
	deadline = time.Now().Add(5 * time.Second)
	var failure int
	for time.Now().Before(deadline) {
		if err := reopened.Reader.QueryRow("SELECT max(failure) FROM crew_tell_posts").Scan(&failure); err == nil && failure != 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if failure != http.StatusNotFound || forwarded.Load() != 2 {
		t.Fatalf("revoked account delivery: result=%d, forwarded %d requests", failure, forwarded.Load())
	}
}

func itemTextForTest(item state.CrewItem) string {
	var body struct{ Text string }
	_ = json.Unmarshal(item.Body, &body)
	return body.Text
}
