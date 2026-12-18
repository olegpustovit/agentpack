package integration

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustCrewThreadWritesGoParity(t *testing.T) {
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
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome, replicaHome := filepath.Join(root, "go"), filepath.Join(root, "rust"), filepath.Join(root, "replica")
	const node = "fixture-writer"
	seedCrewThreadWrites(t, goHome, node)
	seedCrewThreadWrites(t, replicaHome, "fixture-replica")
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	p := &crewParity{t: t, goHome: goHome, ids: map[string]map[string]string{goHome: {}}}
	p.record(node, nil)
	goStore, rustStore, replica := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome), openCrewThreadStore(t, replicaHome)
	ctx := t.Context()
	site, err := rustStore.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	version := func(store *state.Store) int64 {
		t.Helper()
		version, err := store.DBVersion(ctx)
		if err != nil {
			t.Fatal(err)
		}
		return version
	}
	cursor := version(rustStore)
	captureCount := func(store *state.Store) int64 {
		t.Helper()
		var count int64
		if err := store.Reader.QueryRowContext(ctx, `SELECT count(*) FROM sync_log WHERE "table" IN ('crew_threads','crew_members')`).Scan(&count); err != nil {
			t.Fatal(err)
		}
		return count
	}
	goChanges, rustChanges := captureCount(goStore), captureCount(rustStore)
	checkpoint := func(query string) { p.recordStateAfter(goStore, query, len(p.observations)) }
	unchanged := func() {
		t.Helper()
		if goCount, rustCount := captureCount(goStore), captureCount(rustStore); goCount != goChanges || rustCount != rustChanges {
			t.Fatalf("rejected edit captured Crew changes: Go %d -> %d, Rust %d -> %d", goChanges, goCount, rustChanges, rustCount)
		}
		for _, store := range []*state.Store{goStore, rustStore} {
			thread, err := store.CrewThread(ctx, "owner-fixture", "legacy")
			members, membersErr := store.CrewMembers(ctx, "owner-fixture", "legacy")
			if err != nil || membersErr != nil || thread.NodeID != "" || thread.Rev != 1 || len(members) != 1 || !members[0].Active || members[0].Rev != 1 {
				t.Fatalf("rejected edit changed the legacy thread or roster: %+v %+v (%v, %v)", thread, members, err, membersErr)
			}
		}
	}
	replay := func(id string, hasRoster bool) {
		t.Helper()
		changes, batch, next := crewBatch(t, rustStore, cursor)
		var thread, roster bool
		for _, change := range changes {
			if change.DBVersion != batch || change.Node != "fixture-writer" {
				t.Fatalf("unexpected capture position or caller: %+v", change)
			}
			thread = thread || change.Table == "crew_threads"
			roster = roster || change.Table == "crew_members"
		}
		if !thread || roster != hasRoster {
			t.Fatalf("capture batch does not match the thread and roster edit: %+v", changes)
		}
		rejects, err := replica.Replicator().ApplyPage(ctx, changes, site, next)
		if err != nil || len(rejects) != 0 {
			t.Fatalf("Go rejected capture batch %d: %+v (%v)", batch, rejects, err)
		}
		want, err := rustStore.CrewThread(ctx, "owner-fixture", id)
		got, gotErr := replica.CrewThread(ctx, "owner-fixture", id)
		if err != nil || gotErr != nil || got != want || got.NodeID != "fixture-writer" {
			t.Fatalf("replayed thread differs: want %+v (%v), got %+v (%v)", want, err, got, gotErr)
		}
		wantMembers, err := rustStore.CrewMembers(ctx, "owner-fixture", id)
		gotMembers, gotErr := replica.CrewMembers(ctx, "owner-fixture", id)
		if err != nil || gotErr != nil || !slices.Equal(wantMembers, gotMembers) {
			t.Fatalf("replayed roster differs: want %+v (%v), got %+v (%v)", wantMembers, err, gotMembers, gotErr)
		}
		cursor = next
	}
	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status            int
		body, mime, cache string
	}
	call := func(record network.NodeRecord, method, path, body, who string) (reply, error) {
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(ctx, method, origin+path, strings.NewReader(body))
		if err != nil {
			return reply{}, err
		}
		request.Header.Set("Content-Type", "application/json")
		switch who {
		case "cli":
			request.Header.Set("Authorization", "Bearer "+record.Secret)
		case "forwarded":
			request.Header.Set("Authorization", "Bearer "+record.Secret)
			request.Header.Set("X-Forwarded-Host", "outside.example")
		case "no-origin":
			request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		default:
			request.Header.Set("Origin", origin)
			if who != "" {
				request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
			}
		}
		response, err := client.Do(request)
		if err != nil {
			return reply{}, err
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		return reply{response.StatusCode, string(data), response.Header.Get("Content-Type"), response.Header.Get("Cache-Control")}, err
	}
	invoke := func(record network.NodeRecord, method, path, body, who string) reply {
		t.Helper()
		response, err := call(record, method, path, body, who)
		if err != nil {
			t.Fatal(err)
		}
		return response
	}
	var beforeSQL string
	record := func(method, path, input, who string, want reply) {
		if p.input == nil {
			return
		}
		headers := map[string]string{"Content-Type": "application/json"}
		switch who {
		case "cli":
			headers["Authorization"] = "Bearer $NODE_TOKEN"
		case "forwarded":
			headers["Authorization"] = "Bearer $NODE_TOKEN"
			headers["X-Forwarded-Host"] = "outside.example"
		case "no-origin":
			headers["Cookie"] = "agentpack_session=owner"
		default:
			headers["Origin"] = "$ORIGIN"
			if who != "" {
				headers["Cookie"] = "agentpack_session=" + who
			}
		}
		canonical := p.canonical(goHome, crewReply{body: want.body})
		if len(input) > 128<<10 {
			input = strings.ReplaceAll(input, strings.Repeat("x", 128<<10), "$OVERSIZE_TITLE")
		}
		p.observations = append(p.observations, goParityHTTP{
			Method: method, Path: path, Request: headers, Input: input, Status: want.status,
			Body: []string{canonical.body}, Headers: []string{want.mime, want.cache}, BeforeSQL: beforeSQL,
			Denied: who == "forwarded",
		})
		beforeSQL = ""
	}
	check := func(method, path, input, who string, status int, includes string) reply {
		t.Helper()
		want := invoke(goRecord, method, path, input, who)
		got := invoke(rustRecord, method, path, input, who)
		if want.status != status || got != want || !strings.Contains(got.body, includes) {
			t.Fatalf("%s %s expected %d and %q\nGo   %+v\nRust %+v", method, path, status, includes, want, got)
		}
		record(method, path, input, who, want)
		return got
	}
	const threads = "/api/crew/threads"
	const legacy = threads + "/legacy"
	const valid = `{"title":"New <thread>","project_key":"proj","harness":"codex","model":"fixture","agents":["lead","peer","lead"]}`
	check("POST", threads, valid, "", 401, "login required")
	check("POST", threads, valid, "member", 404, `{"error":"not_found"}`)
	check("POST", threads, valid, "no-origin", 403, "origin required")
	if got := invoke(rustRecord, "POST", threads, valid, "forwarded"); got.status < 400 {
		t.Fatalf("forwarded local credential wrote a thread: %+v", got)
	}
	record("POST", threads, valid, "forwarded", reply{})
	check("POST", threads, `{"agents":["lead","member-agent"]}`, "owner", 404, `{"error":"not_found"}`)
	check("POST", threads, `{"agents":["retired"]}`, "owner", 409, `{"error":"conflict"}`)
	for _, invalid := range []string{`{"agents":[]}`, `{"agents":["lead"],"lead":"peer"}`, `{"agents":["lead"],"harness":"agent"}`, `{"agents":["lead"]} {}`, `{"title":"` + strings.Repeat("x", 128<<10) + `"}`} {
		check("POST", threads, invalid, "owner", 400, `{"error":"invalid_request"}`)
	}
	check("PATCH", threads+"/foreign", `{"rev":1}`, "owner", 404, `{"error":"not_found"}`)
	check("PATCH", threads+"/offline", `{"rev":1}`, "owner", 503, `{"error":"thread_offline"}`)
	check("PATCH", legacy, `{"rev":2,"title":"stale"}`, "owner", 409, `{"error":"conflict"}`)
	check("PATCH", legacy, `{"rev":1,"agents":["lead","peer","missing"]}`, "owner", 404, `{"error":"not_found"}`)
	check("PATCH", legacy, `{"rev":1,"title":"failed commit","agents":["peer"],"lead":"peer"}`, "owner", 500, `{"error":"crew_failed"}`)
	unchanged()
	checkpoint(`SELECT json_array((SELECT node_id FROM crew_threads WHERE id='legacy'),
		(SELECT json_extract(spec,'$.rev') FROM crew_threads WHERE id='legacy'),
		(SELECT json_group_array(json_array(agent_id,json_extract(spec,'$.active'),json_extract(spec,'$.rev'))) FROM crew_members WHERE thread_id='legacy'))`)
	captured := func() {
		checkpoint(`SELECT json_group_array("table") FROM (SELECT DISTINCT "table" FROM sync_log
			WHERE batch=(SELECT max(batch) FROM sync_log WHERE "table"='crew_threads') ORDER BY "table")`)
	}

	normalize := func(response reply) (string, reply) {
		t.Helper()
		var thread struct {
			ID        string `json:"id"`
			CreatedAt string `json:"created_at"`
		}
		if err := json.Unmarshal([]byte(response.body), &thread); err != nil || response.status != 200 || len(thread.ID) != 26 || strings.Trim(thread.ID, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567") != "" {
			t.Fatalf("invalid create response: %+v (%v)", response, err)
		}
		if _, err := time.Parse(time.RFC3339Nano, thread.CreatedAt); err != nil {
			t.Fatal(err)
		}
		response.body = strings.NewReplacer(thread.ID, "CREATED-ID", thread.CreatedAt, "CREATED-AT").Replace(response.body)
		return thread.ID, response
	}
	goCreated := invoke(goRecord, "POST", threads, valid, "owner")
	_, want := normalize(goCreated)
	newID, got := normalize(invoke(rustRecord, "POST", threads, valid, "owner"))
	if got != want || !strings.Contains(got.body, `"lead":"lead"`) {
		t.Fatalf("create differed\nGo   %+v\nRust %+v", want, got)
	}
	record("POST", threads, valid, "owner", goCreated)
	replay(newID, true)
	captured()
	check("PATCH", legacy+"?node=irrelevant", `{"REV":1,"TITLE":"before","title":"after","agents":["peer"],"lead":"peer"}`, "cli", 200, `"title":"after"`)
	replay("legacy", true)
	captured()
	check("PATCH", legacy, `{"rev":2,"agents":null,"model":"changed"}`, "owner", 200, `"model":"changed"`)
	replay("legacy", false)
	captured()
	check("PATCH", legacy, `{"rev":3,"agents":[]}`, "owner", 400, `{"error":"invalid_request"}`)
	check("PATCH", legacy, `{"rev":3,"agents":["lead","peer"],"lead":"lead"}`, "owner", 200, `"agent_id":"lead","active":true,"joined_seq":6,"rev":3`)
	replay("legacy", true)
	captured()

	const race = `{"rev":4,"title":"one update"}`
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		outcomes := make(chan string, 2)
		for range 2 {
			go func() {
				r, err := call(record, "PATCH", legacy, race, "owner")
				if err != nil {
					outcomes <- err.Error()
					return
				}
				outcomes <- fmt.Sprint(r.status)
			}()
		}
		status := []string{<-outcomes, <-outcomes}
		slices.Sort(status)
		if !slices.Equal(status, []string{"200", "409"}) {
			t.Fatalf("concurrent edit did not honor revision: %v", status)
		}
	}
	if p.input != nil {
		record("PATCH", legacy, race, "owner", reply{})
		p.observations[len(p.observations)-1].RaceStatuses = []int{200, 409}
	}
	check("GET", legacy, "", "owner", 200, `"rev":5`)
	replay("legacy", false)
	captured()
	for _, store := range []*state.Store{goStore, rustStore} {
		if _, err := store.DB.Exec("UPDATE local_node SET account_email='member@example.com' WHERE id=1"); err != nil {
			t.Fatal(err)
		}
	}
	beforeSQL = "UPDATE local_node SET account_email='member@example.com' WHERE id=1"
	check("POST", threads, valid, "cli", 404, `{"error":"not_found"}`)
	check("GET", legacy, "", "owner", 200, `"rev":5`)
}

func openCrewThreadStore(t *testing.T, home string) *state.Store {
	t.Helper()
	store, err := state.Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = store.Close() })
	return store
}

func seedCrewThreadWrites(t *testing.T, home, node string) {
	t.Helper()
	seedLifecycleState(t, home, node)
	store := openCrewThreadStore(t, home)
	for _, sql := range crewThreadFixtureSQL {
		if _, err := store.DB.Exec(sql); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
}

var crewThreadFixtureSQL = []string{
	`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{}'),('peer','owner-fixture','{}'),('retired','owner-fixture','{"retired_at":1}'),('member-agent','member-fixture','{}')`,
	`INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES ('legacy','owner-fixture',1700000000123,'','{"lead":"lead","title":"legacy","summary":"preserve this","summary_through":3,"rev":1}'),('offline','owner-fixture',1700000000123,'unavailable-node','{"lead":"lead","rev":1}'),('foreign','member-fixture',1700000000123,'','{"lead":"member-agent","rev":1}')`,
	`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('legacy','lead','owner-fixture','{"active":true,"joined_seq":2,"rev":1}')`,
	`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body) VALUES ('legacy',5,'fixture-post','owner-fixture',1700000000456,'owner','message','{"text":"keep"}')`,
	`CREATE TRIGGER fixture_reject_edit BEFORE UPDATE OF spec ON crew_threads WHEN json_extract(NEW.spec,'$.title')='failed commit' BEGIN SELECT RAISE(ABORT,'fixture write failure'); END`,
}
