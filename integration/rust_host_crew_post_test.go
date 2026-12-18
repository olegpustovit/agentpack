package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustCrewPostGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node = "fixture-post-node"
	seedCrewThreadWrites(t, goHome, node)
	goStore := openCrewThreadStore(t, goHome)
	seed := []string{
		// Keep the Rust dispatcher at its catch-up gate while Go uses route-only fixtures.
		"INSERT INTO registry_peers(node_id,mesh) VALUES('offline-post-fixture',1)",
		"INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('legacy','peer','owner-fixture','{\"active\":true,\"joined_seq\":2}')",
		"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,op_id) VALUES('legacy',6,'fixture-question','owner-fixture',1700000000457,'agent','peer','question','{\"text\":\"question\"}','question:waiting')",
		"INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution) VALUES('waiting','owner-fixture','legacy','peer',5,'waiting',1,'{\"status\":\"needs_you\",\"rev\":1}')",
		"CREATE TRIGGER reject_post_turn BEFORE INSERT ON crew_turns WHEN EXISTS (SELECT 1 FROM crew_items i WHERE i.thread_id=NEW.thread_id AND i.seq=NEW.trigger_seq AND i.op_id='rollback') BEGIN SELECT RAISE(ABORT,'fixture rollback'); END",
	}
	for _, query := range seed {
		if _, err := goStore.DB.Exec(query); err != nil {
			t.Fatal(err)
		}
	}
	if err := goStore.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	goStore = openCrewThreadStore(t, goHome)
	rustStore := openCrewThreadStore(t, rustHome)
	rust, _, _ := startManagedRust(t, installBrowserParity(t, root, host, library), rustHome)
	// Register the original Go route without starting the asynchronous dispatcher.
	mux := http.NewServeMux()
	crew.New(goStore, nil, nil).WithHome(goHome).Register(mux, &crew.WakeScheduler{Store: goStore})

	const path = "/api/crew/threads/legacy/items"
	p := &crewParity{t: t, goHome: goHome, ids: map[string]map[string]string{goHome: {}}}
	p.recordSetup(crewReplayInput{Node: node, SQL: append(append([]string(nil), crewThreadFixtureSQL...), seed...), Preview: true})
	type reply struct {
		status int
		body   string
	}
	call := func(native bool, path, body, who string) reply {
		t.Helper()
		if !native {
			request := httptest.NewRequest(http.MethodPost, path, strings.NewReader(body))
			actor := session.BrowserActor(who + "@example.com")
			actor.Incarnation = who + "-fixture"
			response := httptest.NewRecorder()
			mux.ServeHTTP(response, request.WithContext(session.WithActor(request.Context(), actor)))
			return reply{response.Code, response.Body.String()}
		}
		origin := "http://" + rust.Address
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
		request.Header.Set("Origin", origin)
		response, err := http.DefaultClient.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		return reply{response.StatusCode, string(data)}
	}
	record := func(input, who string, want reply) {
		if p.input == nil {
			return
		}
		canonical := p.canonical(goHome, crewReply{body: want.body})
		p.observations = append(p.observations, goParityHTTP{
			Method: "POST", Path: path, Input: input, Status: want.status, Headers: []string{}, Body: []string{canonical.body},
			Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + who},
		})
	}
	checkpoint := func(query string) { p.recordStateAfter(goStore, query, len(p.observations)) }
	check := func(body, who string, status int) {
		t.Helper()
		want, got := call(false, path, body, who), call(true, path, body, who)
		if got != want || got.status != status {
			t.Fatalf("post expected %d, Go %+v, Rust %+v", status, want, got)
		}
		record(body, who, want)
	}
	const post = "{\"op_id\":\"original\",\"text\":\"Look at <this> & follow up\"}"
	check(post, "member", 404)
	check("{\"op_id\":\"invalid:namespace\",\"text\":\"text\"}", "owner", 400)
	check("{\"op_id\":\"bad-target\",\"text\":\"text\",\"to\":[\"other-account\"]}", "owner", 404)
	check("{\"op_id\":\"bad-reply\",\"text\":\"text\",\"reply_to\":99}", "owner", 404)
	check("{\"op_id\":\"rollback\",\"text\":\"text\"}", "owner", 500)
	for _, store := range []struct {
		native bool
		label  string
	}{{false, "Go"}, {true, "Rust"}} {
		backend := goStore
		if store.native {
			backend = rustStore
		}
		thread, err := backend.CrewThread(t.Context(), "owner-fixture", "legacy")
		if err != nil || thread.NodeID != "" {
			t.Fatalf("%s failed post adopted its thread: %+v, %v", store.label, thread, err)
		}
		_, high, err := backend.CrewItems(t.Context(), "owner-fixture", "legacy", 0, 100)
		if err != nil || high != 6 {
			t.Fatalf("%s failed post wrote an item: %d, %v", store.label, high, err)
		}
	}
	checkpoint("SELECT json_array((SELECT node_id FROM crew_threads WHERE id='legacy'), (SELECT max(seq) FROM crew_items WHERE thread_id='legacy'))")
	before, err := rustStore.DBVersion(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	normalize := func(r reply, agent string) string {
		t.Helper()
		var result struct {
			Item struct {
				ID, At string
				Seq    int64
			}
			Turn struct {
				ID, Status string
				AgentID    string `json:"agent_id"`
			}
		}
		if err := json.Unmarshal([]byte(r.body), &result); err != nil || r.status != 200 || len(result.Item.ID) != 26 || result.Item.Seq < 7 || result.Item.At == "" || result.Turn.ID != "route:"+result.Item.ID || result.Turn.AgentID != agent || result.Turn.Status != "queued" {
			t.Fatalf("unexpected routed post: %+v (%v)", r, err)
		}
		return strings.NewReplacer(result.Item.ID, "ITEM", result.Item.At, "AT").Replace(r.body)
	}
	for index, step := range []struct{ body, agent string }{
		{post, "peer"},
		{"{\"op_id\":\"explicit\",\"text\":\"text\",\"to\":[\"lead\"],\"reply_to\":6}", "lead"},
		{"{\"op_id\":\"reply\",\"text\":\"text\",\"reply_to\":6}", "peer"},
	} {
		want, got := call(false, path, step.body, "owner"), call(true, path, step.body, "owner")
		if normalize(want, step.agent) != normalize(got, step.agent) {
			t.Fatalf("Go %+v, Rust %+v", want, got)
		}
		if replay := call(true, path, step.body, "owner"); replay != got {
			t.Fatalf("duplicate produced a different post: %+v, first %+v", replay, got)
		}
		record(step.body, "owner", want)
		record(step.body, "owner", want)
		checkpoint(`SELECT json_group_array("table") FROM (SELECT DISTINCT "table" FROM sync_log
			WHERE batch=(SELECT max(batch) FROM sync_log WHERE "table"='crew_items') ORDER BY "table")`)
		changes, _, next := crewBatch(t, rustStore, before)
		var item, turn, thread bool
		for _, change := range changes {
			item = item || change.Table == "crew_items"
			turn = turn || change.Table == "crew_turns"
			thread = thread || change.Table == "crew_threads"
		}
		if !item || !turn || thread != (index == 0) {
			t.Fatalf("unexpected capture batch: %+v", changes)
		}
		before = next
	}
	check(strings.Replace(post, "Look at", "Changed", 1), "owner", 409)

	// The native queue entry can be claimed and receive a receipt through the
	// same attempt-fenced Go transactions used after a gateway handoff.
	const owner = "owner-fixture"
	actor := session.BrowserActor("owner@example.com")
	actor.Incarnation = owner
	chat := session.SessionInfo{ID: "session-synthetic", Harness: "codex", Transport: "acp", Tools: true, StartedBy: &actor}
	saved, err := rustStore.CrewItemByOp(t.Context(), owner, "legacy", "original")
	if err != nil {
		t.Fatal(err)
	}
	turn, err := rustStore.ClaimCrewTurn(t.Context(), owner, "route:"+saved.ID, time.Now())
	if err != nil || turn.Status != "running" || turn.Attempt != 1 {
		t.Fatalf("Go could not claim the Rust queue entry: %+v, %v", turn, err)
	}
	chat.CrewLink = &session.CrewLink{ThreadID: turn.ThreadID, AgentID: turn.AgentID, TurnChat: true}
	if err := session.UpsertSession(t.Context(), rustStore.DB, chat); err != nil {
		t.Fatal(err)
	}
	binding := runtimecrew.Binding{AccountID: owner, ThreadID: "legacy", AgentID: turn.AgentID, TurnID: turn.ID, Attempt: turn.Attempt}
	receipt := json.RawMessage("{\"harness\":\"codex\"}")
	if err := rustStore.SaveCrewReceipt(t.Context(), binding, chat.ID, receipt); err != nil {
		t.Fatal(err)
	}
	binding.Attempt++
	if err := rustStore.SaveCrewReceipt(t.Context(), binding, "session-other", receipt); err == nil {
		t.Fatal("Go accepted a receipt from an unclaimed attempt")
	}
	turn, err = rustStore.CrewTurn(t.Context(), owner, turn.ID)
	if err != nil || turn.SessionID != chat.ID || string(turn.Receipt) != string(receipt) {
		t.Fatalf("receipt lost its original binding: %+v, %v", turn, err)
	}
	const follow = `{"op_id":"busy","text":"text"}`
	goFollow, rustFollow := call(false, path, follow, "owner"), call(true, path, follow, "owner")
	if goPost, rustPost := normalize(goFollow, "peer"), normalize(rustFollow, "peer"); goPost != rustPost {
		t.Fatalf("queued follow-up differs\nGo   %s\nRust %s", goPost, rustPost)
	}
	record(follow, "owner", goFollow)
	checkpoint(`SELECT json_group_array(json(row)) FROM (
		SELECT json_array(i.op_id,i.seq,t.agent_id,t.trigger_seq,t.chain_root=t.id,t.chain_depth,
			json_extract(t.execution,'$.status')) AS row
		FROM crew_items i JOIN crew_turns t ON t.id='route:'||i.id AND t.account=i.account
		WHERE i.thread_id='legacy' ORDER BY i.seq)`)
}
