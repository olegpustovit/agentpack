package integration

import (
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const archiveFixtureNode = "fixture-archive-node"

// Register the production Go routes without running their dispatcher. The
// fixture keeps its queued attempts stable and never starts a real worker.
type offlineCrewHost struct{ crew.Host }

func (offlineCrewHost) ForwardCrew(w http.ResponseWriter, _ *http.Request, _ string) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusServiceUnavailable)
	_, _ = io.WriteString(w, "{\"error\":\"thread_offline\"}\n")
}

func TestRustCrewArchiveGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome, receiverHome := filepath.Join(root, "go"), filepath.Join(root, "rust"), filepath.Join(root, "receiver")
	seedCrewArchive(t, goHome, archiveFixtureNode)
	seedCrewArchive(t, receiverHome, "fixture-archive-receiver")
	if err := os.Mkdir(rustHome, 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, filepath.Join(goHome, "state.db"), filepath.Join(rustHome, "state.db"), 0600)
	// Hold the Rust dispatcher at its catch-up gate, like the Go route-only fixture.
	paused := openCrewThreadStore(t, rustHome)
	if _, err := paused.DB.Exec("INSERT INTO registry_peers(node_id,mesh) VALUES('offline-archive-fixture',1)"); err != nil {
		t.Fatal(err)
	}
	if err := paused.Close(); err != nil {
		t.Fatal(err)
	}
	binary := installBrowserParity(t, root, host, library)
	record, _, _ := startManagedRust(t, binary, rustHome)
	goStore, rustStore, receiver := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome), openCrewThreadStore(t, receiverHome)
	goMux := http.NewServeMux()
	crew.New(goStore, offlineCrewHost{}, nil).Register(goMux, &crew.WakeScheduler{})
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	ctx := t.Context()
	const owner = "owner-fixture"
	const base = "/api/crew/threads/"
	origin := "http://" + record.Address
	p := &crewParity{t: t, goHome: goHome, ids: map[string]map[string]string{goHome: {}}}
	var safety []goParityHTTP
	captures := map[int][]string{}
	if goParityFixtureDir(t) != "" {
		var seed []string
		for _, table := range []struct{ name, fields string }{
			{"crew_threads", "id,account,created_at,node_id,spec"},
			{"crew_turns", "id,account,thread_id,agent_id,trigger_seq,execution"},
			{"crew_members", "thread_id,agent_id,account,spec"},
			{"crew_items", "thread_id,seq,id,account,author_kind,kind,body,op_id"},
			{"sessions", "id,node_id,transport,ended_at,crew_link,started_by"},
		} {
			seed = append(seed, goParitySeedRows(t, goStore.DB, table.name, table.fields)...)
		}
		seed = append(seed, archiveRollbackTrigger, "INSERT INTO registry_peers(node_id,mesh) VALUES('offline-archive-fixture',1)")
		p.recordSetup(crewReplayInput{Node: archiveFixtureNode, SQL: seed})
	}
	type reply struct {
		status int
		body   string
	}
	call := func(method, path, body, who string) reply {
		t.Helper()
		r, err := http.NewRequestWithContext(ctx, method, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		switch who {
		case "cli":
			r.Header.Set("Authorization", "Bearer "+record.Secret)
		case "no-origin":
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		default:
			r.Header.Set("Origin", origin)
			if who != "" {
				r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
			}
		}
		response, err := client.Do(r)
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
	compare := func(method, path, body, who string, status int) {
		t.Helper()
		account := owner
		if who == "member" {
			account = "member-fixture"
		}
		r := httptest.NewRequest(method, path, strings.NewReader(body))
		r = r.WithContext(session.WithActor(r.Context(), session.Actor{Incarnation: account}))
		w := httptest.NewRecorder()
		goMux.ServeHTTP(w, r)
		want := reply{w.Code, w.Body.String()}
		if got := call(method, path, body, who); got != want || got.status != status {
			t.Fatalf("%s %s expected %d, Go %+v, Rust %+v", method, path, status, want, got)
		}
		if p.input != nil {
			headers := map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + who}
			if who == "cli" {
				headers = map[string]string{"Authorization": "Bearer $NODE_TOKEN"}
			}
			if len(body) > 128<<10 {
				body = "$OVERSIZE_TITLE"
			}
			p.observations = append(p.observations, goParityHTTP{Method: method, Path: path, Input: body,
				Request: headers, Status: want.status, Headers: []string{}, Body: []string{want.body}})
		}
	}
	type saved struct {
		thread  state.CrewThread
		turns   []state.CrewTurn
		items   []state.CrewItem
		members []state.CrewMember
	}
	snapshot := func(store *state.Store, id string) saved {
		t.Helper()
		thread, err := store.CrewThread(ctx, owner, id)
		if err != nil {
			t.Fatal(err)
		}
		turns, err := store.CrewTurns(ctx, owner, id, "")
		if err != nil {
			t.Fatal(err)
		}
		items, _, err := store.CrewItems(ctx, owner, id, -1, 200)
		if err != nil {
			t.Fatal(err)
		}
		members, err := store.CrewMembers(ctx, owner, id)
		if err != nil {
			t.Fatal(err)
		}
		return saved{thread, turns, items, members}
	}
	cursor, err := rustStore.DBVersion(ctx)
	if err != nil {
		t.Fatal(err)
	}
	site, err := rustStore.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	unchanged := func() {
		t.Helper()
		if changes, _, _ := crewBatch(t, rustStore, cursor); len(changes) != 0 {
			t.Fatalf("no-op or rejected request captured changes after %d: %+v", cursor, changes)
		}
		if p.input != nil {
			captures[len(p.observations)] = []string{}
		}
	}
	replay := func(id string, tables ...string) {
		t.Helper()
		changes, batch, next := crewBatch(t, rustStore, cursor)
		seen := map[string]bool{}
		for _, c := range changes {
			if c.DBVersion != batch || c.Node != archiveFixtureNode {
				t.Fatalf("unexpected capture version or owner: %+v", c)
			}
			seen[c.Table] = true
		}
		for _, table := range tables {
			if !seen[table] {
				t.Fatalf("expected capture on %s, got %v", table, seen)
			}
		}
		if p.input != nil {
			captures[len(p.observations)] = tables
		}
		if len(seen) != len(tables) {
			t.Fatalf("unexpected captured tables: %v", seen)
		}
		if rejects, err := receiver.Replicator().ApplyPage(ctx, changes, site, next); err != nil || len(rejects) != 0 {
			t.Fatalf("Go rejected capture batch: %+v (%v)", rejects, err)
		}
		if got, want := snapshot(receiver, id), snapshot(rustStore, id); !reflect.DeepEqual(got, want) {
			t.Fatalf("replayed state differs\nGo   %+v\nRust %+v", got, want)
		}
		cursor = next
	}
	normalize := func(s saved) saved {
		t.Helper()
		s.turns, s.items = slices.Clone(s.turns), slices.Clone(s.items)
		if s.thread.ArchivedAt > 0 {
			s.thread.ArchivedAt = 1
		}
		for i := range s.turns {
			if turn := &s.turns[i]; turn.Status == "canceled" && turn.EndedAt > 0 {
				turn.EndedAt = 1
			}
		}
		for i := range s.items {
			if item := &s.items[i]; strings.HasPrefix(item.OpID, "stopped:") {
				if len(item.ID) != 26 || item.At == 0 {
					t.Fatalf("invalid stop notice identity: %+v", item)
				}
				item.ID, item.At = "STOP-ID", 1
			}
		}
		return s
	}
	checkSaved := func(id string) saved {
		t.Helper()
		got, want := snapshot(rustStore, id), snapshot(goStore, id)
		if n, w := normalize(got), normalize(want); !reflect.DeepEqual(n, w) {
			t.Fatalf("saved state differs for %s\nGo   %+v\nRust %+v", id, w, n)
		}
		if p.input != nil {
			query := strings.ReplaceAll(archiveReplayState, "$THREAD", id)
			p.recordStateAfter(goStore, query, len(p.observations))
		}
		return got
	}

	compare("DELETE", base+"archive", "", "member", 404)
	compare("DELETE", base+"remote", "", "owner", 503)
	compare("POST", base+"remote/stop", "", "cli", 503)
	compare("POST", base+"unknown/stop", "", "owner", 404)
	compare("DELETE", base+"archive", strings.Repeat("x", 128<<10+1), "owner", 400)
	recordSafety := func(method, path, who string, actual reply) {
		if p.input == nil {
			return
		}
		headers := map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + who}
		switch who {
		case "cli":
			headers = map[string]string{"Authorization": "Bearer $NODE_TOKEN"}
		case "no-origin":
			headers = map[string]string{"Cookie": "agentpack_session=owner"}
		case "":
			delete(headers, "Cookie")
		}
		safety = append(safety, goParityHTTP{Method: method, Path: path, Request: headers, Status: actual.status, Headers: []string{}, Body: []string{actual.body}})
	}
	if got := call("POST", base+"archive/stop", "", "no-origin"); got.status != 403 || got.body != "origin required\n" {
		t.Fatalf("missing origin authenticated a browser write: %+v", got)
	} else {
		recordSafety("POST", base+"archive/stop", "no-origin", got)
	}
	if got := call("DELETE", base+"archive", "", ""); got.status != 401 {
		t.Fatalf("anonymous archive was not refused: %+v", got)
	} else {
		recordSafety("DELETE", base+"archive", "", got)
	}
	for _, id := range []string{"busy", "waiting-live", "waiting-unresolved"} {
		before := snapshot(rustStore, id)
		for _, step := range []struct{ method, path, who string }{{"DELETE", base + id, "owner"}, {"POST", base + id + "/stop", "cli"}} {
			got := call(step.method, step.path, "", step.who)
			if got.status != 409 || got.body != "{\"error\":\"conflict\"}\n" {
				t.Fatalf("potentially live turn %s was not refused: %+v", id, got)
			}
			recordSafety(step.method, step.path, step.who, got)
		}
		if got := snapshot(rustStore, id); !reflect.DeepEqual(got, before) {
			t.Fatalf("refusal changed %s: before %+v, after %+v", id, before, got)
		}
	}
	before := snapshot(rustStore, "rollback")
	compare("DELETE", base+"rollback", "", "owner", 500)
	if got := checkSaved("rollback"); !reflect.DeepEqual(got, before) {
		t.Fatalf("archive failure changed state: before %+v, after %+v", before, got)
	}
	unchanged()

	compare("DELETE", base+"archive?node=irrelevant", "", "owner", 204)
	archived := checkSaved("archive")
	if archived.thread.NodeID != archiveFixtureNode || archived.thread.Rev != 8 || archived.thread.ArchivedAt == 0 || archived.thread.Summary != "keep summary" || len(archived.turns) != 3 || len(archived.items) != 2 || archived.items[1].OpID != "stopped:archive-cap" {
		t.Fatalf("unexpected archive state: %+v", archived)
	}
	for _, turn := range archived.turns[:2] {
		if turn.Status != "canceled" || turn.Rev != 4 || turn.EndedAt != archived.thread.ArchivedAt {
			t.Fatalf("archive did not stop pending turn in same transaction: %+v", turn)
		}
	}
	if foreign, err := rustStore.CrewTurn(ctx, "member-fixture", "foreign-turn"); err != nil || foreign.Status != "running" || foreign.EndedAt != 0 || foreign.Rev != 2 {
		t.Fatalf("archive affected a foreign account's turn: %+v (%v)", foreign, err)
	}
	replay("archive", "crew_threads", "crew_turns", "crew_items")
	compare("DELETE", base+"archive", "", "cli", 204)
	compare("POST", base+"archive/stop", "", "owner", 204)
	unchanged()
	compare("POST", base+"stop/stop", "ignored body", "cli", 204)
	stopped := checkSaved("stop")
	if stopped.thread.ArchivedAt != 0 || stopped.thread.Rev != 7 || len(stopped.items) != 2 || stopped.turns[0].Status != "canceled" || stopped.turns[1].Status != "canceled" {
		t.Fatalf("stop changed thread settings or repeated a consumed cap notice: %+v", stopped)
	}
	replay("stop", "crew_turns")
	compare("POST", base+"stop/stop", "", "owner", 204)
	unchanged()
	const secret = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	worker := func(thread string, answer func(http.ResponseWriter, *http.Request)) {
		t.Helper()
		want := "/conversation/crew-attempts/" + network.CrewAttemptID(thread+"-working", 1)
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Method != http.MethodDelete || r.URL.Path != want || r.Header.Get("Authorization") != "Bearer "+secret || r.Header.Get("Cookie") != "" {
				t.Errorf("unexpected request to guarded worker for %s: %s %s auth=%q cookie=%q", thread, r.Method, r.URL.Path, r.Header.Get("Authorization"), r.Header.Get("Cookie"))
				http.Error(w, "unexpected worker request", 500)
				return
			}
			answer(w, r)
		}))
		t.Cleanup(server.Close)
		id := "session-" + thread
		putFixtureWorker(t, rustHome, id, network.WorkerRecord{ID: id, Address: strings.TrimPrefix(server.URL, "http://"), Secret: secret, PID: os.Getpid()})
	}
	var activeRequests atomic.Int32
	worker("active", func(w http.ResponseWriter, _ *http.Request) {
		if activeRequests.Add(1) == 1 {
			w.WriteHeader(http.StatusAccepted)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
	compare("POST", base+"active/stop", "", "member", 404)
	if activeRequests.Load() != 0 {
		t.Fatal("foreign account reached the active worker")
	}
	compare("POST", base+"active/stop", "", "owner", 204)
	if got := checkSaved("active"); activeRequests.Load() != 2 || got.turns[0].Status != "canceled" {
		t.Fatalf("guard was not polled to completion: %d calls, %+v", activeRequests.Load(), got.turns)
	}
	replay("active", "crew_turns")

	worker("active-race", func(w http.ResponseWriter, r *http.Request) {
		if _, err := rustStore.DB.ExecContext(r.Context(), "UPDATE crew_turns SET execution=json_set(execution,'$.attempt',2,'$.rev',4) WHERE account=? AND id=?", owner, "active-race-working"); err != nil {
			t.Errorf("advance the competing attempt: %v", err)
			http.Error(w, "fixture could not advance attempt", 500)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
	if reply := call("DELETE", base+"active-race", "", "owner"); reply.status != 409 {
		t.Fatalf("a stale worker reply did not fence the archive: %+v", reply)
	} else {
		recordSafety("DELETE", base+"active-race", "owner", reply)
	}
	raced := snapshot(rustStore, "active-race")
	if raced.thread.ArchivedAt != 0 || len(raced.turns) != 1 || raced.turns[0].Status != "running" || raced.turns[0].Attempt != 2 || raced.turns[0].Rev != 4 {
		t.Fatalf("a newer attempt was changed by the stale stop: %+v", raced)
	}
	if p.input != nil {
		recordGoParity(t, "guards.json", map[string]any{
			"safety": safety, "captures": captures,
			"active_path": "/conversation/crew-attempts/" + network.CrewAttemptID("active-working", 1),
			"race_path":   "/conversation/crew-attempts/" + network.CrewAttemptID("active-race-working", 1),
		})
	}
}

const archiveRollbackTrigger = `CREATE TRIGGER fixture_fail_archive BEFORE UPDATE OF spec ON crew_threads WHEN NEW.id='rollback' AND json_extract(NEW.spec,'$.archived_at')>0 BEGIN SELECT RAISE(ABORT,'archive fixture rollback'); END`

const archiveReplayState = `SELECT json_object(
  'thread', json((SELECT json_array(node_id,json_set(spec,'$.archived_at',coalesce(json_extract(spec,'$.archived_at'),0)>0)) FROM crew_threads WHERE id='$THREAD')),
  'turns', json((SELECT json_group_array(json_array(id,account,agent_id,trigger_seq,json_set(execution,'$.ended_at',CASE WHEN json_extract(execution,'$.status')='canceled' THEN json_extract(execution,'$.ended_at')>0 ELSE coalesce(json_extract(execution,'$.ended_at'),0) END))) FROM (SELECT * FROM crew_turns WHERE thread_id='$THREAD' ORDER BY trigger_seq,id))),
  'items', json((SELECT json_group_array(json_array(seq,CASE WHEN op_id LIKE 'stopped:%' THEN 'STOP-ID' ELSE id END,author_kind,kind,json(body),op_id)) FROM (SELECT * FROM crew_items WHERE thread_id='$THREAD' ORDER BY seq))),
  'members', json((SELECT json_group_array(json_array(agent_id,json(spec))) FROM (SELECT * FROM crew_members WHERE thread_id='$THREAD' ORDER BY agent_id))),
  'canceled_at_archive', (SELECT count(*) FROM crew_turns c JOIN crew_threads t ON c.thread_id=t.id WHERE t.id='$THREAD' AND json_extract(c.execution,'$.status')='canceled' AND json_extract(c.execution,'$.ended_at')=json_extract(t.spec,'$.archived_at'))
)`

func seedCrewArchive(t *testing.T, home, node string) {
	t.Helper()
	seedLifecycleState(t, home, node)
	store := openCrewThreadStore(t, home)
	put := func(query string, args ...any) {
		t.Helper()
		if _, err := store.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	for id, node := range map[string]string{
		"archive": "", "stop": archiveFixtureNode, "remote": "other-machine",
		"active": archiveFixtureNode, "active-race": archiveFixtureNode,
		"busy": "", "waiting-live": archiveFixtureNode, "waiting-unresolved": archiveFixtureNode, "rollback": "",
	} {
		put("INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES(?,'owner-fixture',1700000000000,?,?)", id, node, `{"title":"Fixture","lead":"lead","summary":"keep summary","rev":7}`)
	}
	turn := func(thread, suffix, execution string, seq int) {
		t.Helper()
		put("INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,execution) VALUES(?,'owner-fixture',?,'lead',?,?)", thread+"-"+suffix, thread, seq, execution)
	}
	for _, id := range []string{"archive", "stop", "rollback", "busy"} {
		turn(id, "queued", `{"status":"queued","rev":3}`, 1)
	}
	turn("archive", "waiting", `{"status":"needs_you","session_id":"ended-chat","receipt":{"keep":true},"rev":3}`, 2)
	turn("archive", "finished", `{"status":"completed","ended_at":1700000000001,"rev":5}`, 3)
	turn("stop", "waiting", `{"status":"needs_you","rev":3}`, 2)
	turn("busy", "working", `{"status":"running","attempt":1,"rev":3}`, 2)
	for _, id := range []string{"active", "active-race"} {
		turn(id, "working", string(network.MustRawJSON(map[string]any{"status": "running", "attempt": 1, "rev": 3, "session_id": "session-" + id})), 1)
		link := string(network.MustRawJSON(session.CrewLink{TurnChat: true, ThreadID: id, AgentID: "lead"}))
		put("INSERT INTO sessions(id,node_id,transport,crew_link,started_by) VALUES(?,?,'acp',?,?)", "session-"+id, archiveFixtureNode, link, string(network.MustRawJSON(session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"})))
	}

	turn("waiting-live", "waiting", `{"status":"needs_you","rev":1}`, 1)
	turn("waiting-unresolved", "waiting", `{"status":"needs_you","session_id":"missing-chat","rev":1}`, 1)
	put("INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,execution) VALUES('foreign-turn','member-fixture','archive','lead',1,?)", `{"status":"running","rev":2}`)
	put("INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('archive','lead','owner-fixture',?)", `{"active":true,"joined_seq":1,"rev":2}`)
	for _, id := range []string{"archive", "stop", "rollback"} {
		put("INSERT INTO crew_items(thread_id,seq,id,account,author_kind,kind,body,op_id) VALUES(?,1,?,'owner-fixture','system','notice','{}','cap:fixture')", id, id+"-cap")
	}
	put("INSERT INTO crew_items(thread_id,seq,id,account,author_kind,kind,body,op_id) VALUES('stop',2,'continued','owner-fixture','system','handoff','{}','continue:stop-cap')")
	for _, chat := range []struct {
		id, link string
		ended    int64
	}{
		{"ended-chat", `{"turn_chat":true,"thread_id":"archive","agent_id":"lead"}`, 1700000000001},
		{"live-chat", `{"turn_chat":true,"thread_id":"waiting-live","agent_id":"lead"}`, 0},
	} {
		put("INSERT INTO sessions(id,node_id,ended_at,crew_link,started_by) VALUES(?,?,?,?,?)", chat.id, archiveFixtureNode, chat.ended, chat.link, `{"incarnation":"owner-fixture"}`)
	}
	put(archiveRollbackTrigger)
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
}
