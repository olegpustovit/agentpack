package integration

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"regexp"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/state"
)

// TestRustCrewWakesGoParity checks wake edits, manual runs, run history and thread
// attachments against Go.
func TestRustCrewWakesGoParity(t *testing.T) {
	seed := []string{
		`UPDATE crew_threads SET node_id='fixture-wakes' WHERE id='legacy'`,
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('legacy','peer','owner-fixture','{"active":true,"joined_seq":2,"rev":1}')`,
	}
	p := startCrewParity(t, "fixture-wakes", func(home string) { execCrew(t, home, seed...) })
	p.record("fixture-wakes", seed, "run-status", "wake-due")
	ciDue := regexp.MustCompile(`"next_due":"[^"]*"`)
	p.normalize = append(p.normalize, hideCrewRunStatus, func(text string) string {
		// A CI watch is due at the time of the edit.
		if strings.Contains(text, `"kind":"ci"`) || strings.Contains(text, `"kind":"daily"`) {
			return ciDue.ReplaceAllString(text, `"next_due":"AT"`)
		}
		return text
	})
	check := p.check
	const wakes = "/api/crew/wakes"
	due := time.Now().Add(48 * time.Hour).UTC().Truncate(time.Second).Format(time.RFC3339)
	p.fixtureText = strings.NewReplacer(due, "$WAKE_DUE")
	check("GET", wakes, "", "member", 404, `{"error":"not_found"}`)
	check("GET", wakes, "", "owner", 200, `{"wakes":[]}`)
	for _, invalid := range []struct{ body, includes string }{
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"daily","spec":{"time":"9:00","tz":"UTC"}}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"daily","spec":{"time":"09:00","tz":"Local"}}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"daily","spec":{"time":"09:00","tz":"Mars/Base"}}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"once","spec":{"time":"2020-01-01T00:00:00Z"}}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"ci","spec":{"repo":"o/r","branch":"a..b","project_key":"github.com/o/r"}}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":" ","kind":"build_finished"}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"hourly"}`, "invalid_wake"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"build_finished","extra":1}`, "invalid request"},
		{`{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"build_finished","spec":{"color":"red"}}`, "invalid request"},
		{`{"name":"x"} {}`, "expected one JSON object"},
	} {
		check("POST", wakes, invalid.body, "owner", 400, invalid.includes)
	}
	check("POST", wakes, `{"agent_id":"lead","thread_id":"legacy","name":"x","kind":"build_finished","rev":3}`, "owner", 409, "stale_rev")
	check("POST", wakes, `{"agent_id":"retired","thread_id":"legacy","name":"x","kind":"build_finished"}`, "owner", 404, "not_found")
	check("POST", wakes, `{"AGENT_ID":"lead","thread_id":"legacy","Name":" Morning <check> ","kind":"daily","spec":{"TIME":"09:30","tz":"America/New_York"}}`, "owner", 200, `"name":"Morning \u003ccheck\u003e"`)
	check("POST", wakes, `{"agent_id":"peer","thread_id":"legacy","name":"Once","kind":"once","spec":{"time":"`+due+`"}}`, "owner", 200, `"kind":"once"`)
	check("POST", wakes, `{"agent_id":"lead","thread_id":"legacy","name":"CI","kind":"ci","spec":{"repo":"Owner/repo","branch":"main","project_key":"github.com/owner/repo"}}`, "owner", 200, `"kind":"ci"`)
	check("PATCH", wakes+"/id-1", `{"rev":2,"name":"stale"}`, "owner", 409, "stale_rev")
	check("PATCH", wakes+"/id-1", `{"rev":1,"agent_id":"peer"}`, "owner", 400, "invalid_wake")
	check("PATCH", wakes+"/id-1", `{"rev":1,"enabled":false,"renew":true}`, "owner", 200, `"enabled":false`)
	check("PATCH", wakes+"/missing", `{"rev":1}`, "owner", 404, "not_found")
	check("POST", wakes+"/id-2/run", "", "owner", 400, "invalid_wake", "Idempotency-Key", strings.Repeat("k", 129))
	check("POST", wakes+"/id-2/run", "", "owner", 202, "", "Idempotency-Key", "first")
	check("POST", wakes+"/id-2/run", "", "owner", 202, "", "Idempotency-Key", "first")
	check("POST", wakes+"/id-2/run", "", "owner", 409, "wake_busy", "Idempotency-Key", "second")
	check("GET", wakes+"/id-2/runs", "", "owner", 200, `"slot":"manual:first","at":"AT","status":"RUN","turn_id":"wake:id-2:`)
	check("POST", wakes+"/missing/run", "", "owner", 404, "not_found")
	check("DELETE", wakes+"/id-3", "", "owner", 400, "invalid_wake")
	check("DELETE", wakes+"/id-3?rev=9", "", "owner", 409, "stale_rev")
	check("DELETE", wakes+"/id-3?rev=1", "", "owner", 204, "")

	// Thread attachments share the chat blob store's limits and content types.
	const png = "\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
	sum := sha256.Sum256([]byte(png))
	blobs := "/api/crew/threads/legacy/blobs"
	check("POST", blobs, png, "member", 404, "not_found")
	check("POST", blobs, "", "owner", 400, "could not store blob")
	check("POST", blobs, png, "owner", 200, `"mime":"image/png"`)
	check("GET", blobs+"/"+hex.EncodeToString(sum[:]), "", "owner", 200, "PNG")
	check("GET", blobs+"/not-a-sha", "", "owner", 404, "blob not found")
	check("GET", "/api/crew/threads/foreign/blobs/"+hex.EncodeToString(sum[:]), "", "owner", 404, "not_found")

	goStore, rustStore := openCrewThreadStore(t, p.goHome), openCrewThreadStore(t, p.rustHome)
	p.recordState(goStore, `SELECT json_group_array(json_array(agent_id,thread_id,json_extract(spec,'$.name'),json_extract(spec,'$.kind'),json(CASE WHEN json_extract(spec,'$.kind')='once' THEN json_set(json_extract(spec,'$.spec'),'$.time','$WAKE_DUE') ELSE json_extract(spec,'$.spec') END),json_extract(spec,'$.enabled'),json_extract(spec,'$.rev'))) FROM (SELECT * FROM crew_wakes WHERE account='owner-fixture' ORDER BY agent_id)`)
	p.recordState(goStore, `SELECT json_array((SELECT count(*) FROM crew_wake_runs WHERE wake_id='id-2'),(SELECT count(*) FROM crew_wakes WHERE id='id-3'))`)
	for _, alias := range []string{"id-1", "id-2"} {
		want, err := goStore.CrewWake(t.Context(), "owner-fixture", p.id(p.goHome, alias))
		got, gotErr := rustStore.CrewWake(t.Context(), "owner-fixture", p.id(p.rustHome, alias))
		if err != nil || gotErr != nil {
			t.Fatal(err, gotErr)
		}
		for _, w := range []*state.CrewWake{&want, &got} {
			w.ID, w.ScheduleKey, w.ExpiresAt, w.LastRunAt, w.SourceSince, w.ActiveTurn, w.LastSlot = "", "", 0, 0, 0, "", ""
			// The manual run's outcome comes from Go's turn runtime.
			w.LastStatus, w.Failures = "", 0
		}
		if want != got {
			t.Fatalf("stored %s differs\nGo   %+v\nRust %+v", alias, want, got)
		}
	}
}

// TestRustCrewWakeScheduleGoParity lets each gateway's scheduler claim due slots and
// pause an expired watch, then compares the stored wakes, wake items and queued turns.
func TestRustCrewWakeScheduleGoParity(t *testing.T) {
	const past, future int64 = 1700000000000, 9000000000000
	wake := func(id, kind, spec string, nextDue, expires int64) string {
		return fmt.Sprintf(`INSERT INTO crew_wakes(id,account,thread_id,agent_id,spec) VALUES('%s','owner-fixture','legacy','lead',
			'{"schedule_key":"key-%s","id":"%s","agent_id":"lead","thread_id":"legacy","name":"Wake %s","kind":"%s","spec":%s,"enabled":true,"next_due":%d,"expires_at":%d,"rev":1}')`,
			id, id, id, id, kind, spec, nextDue, expires)
	}
	empty := `{"time":"","tz":"","project_key":"","repo":"","branch":""}`
	seed := []string{
		`UPDATE crew_threads SET node_id='fixture-schedule',spec=json_set(spec,'$.archived_at',0) WHERE id='legacy'`,
		`UPDATE crew_agents SET spec=json_set(spec,'$.retired_at',0) WHERE id='lead'`,
		wake("due-once", "once", empty, past, 0),
		wake("due-daily", "daily", `{"time":"09:30","tz":"UTC","project_key":"","repo":"","branch":""}`, past, future),
		wake("expired", "build_finished", empty, 0, past),
		wake("later", "once", empty, future, 0),
	}
	p := startCrewParity(t, "fixture-schedule", func(home string) { execCrew(t, home, seed...) })
	p.recordSetup(crewReplayInput{Node: "fixture-schedule", SQL: append(append([]string(nil), crewThreadFixtureSQL...), seed...), Startup: true})
	goStore, rustStore := openCrewThreadStore(t, p.goHome), openCrewThreadStore(t, p.rustHome)
	read := func(store *state.Store) map[string]state.CrewWake {
		wakes, err := store.CrewWakes(t.Context(), "owner-fixture")
		if err != nil {
			t.Fatal(err)
		}
		byID := map[string]state.CrewWake{}
		for _, w := range wakes {
			w.LastRunAt = 0
			// Go's turn runtime may already have finished a claimed run and counted its
			// outcome; the Rust gateway has no turn runtime yet. Compare what the claim wrote.
			if w.ID == "due-once" || w.ID == "due-daily" {
				w.LastStatus, w.Failures, w.SilentRuns, w.ActiveTurn, w.Enabled = "", 0, 0, "", false
			}
			byID[w.ID] = w
		}
		return byID
	}
	settled := func(wakes map[string]state.CrewWake) bool {
		return wakes["due-once"].LastSlot != "" && wakes["due-daily"].LastSlot != "" && wakes["expired"].LastStatus == "expired"
	}
	// Hang guard: both schedulers run their first pass at startup.
	deadline := time.Now().Add(20 * time.Second)
	for !settled(read(goStore)) || !settled(read(rustStore)) {
		if time.Now().After(deadline) {
			t.Fatalf("schedulers did not claim the due slots\nGo   %+v\nRust %+v", read(goStore), read(rustStore))
		}
		time.Sleep(50 * time.Millisecond)
	}
	want, got := read(goStore), read(rustStore)
	for id := range want {
		if want[id] != got[id] {
			t.Fatalf("scheduled %s differs\nGo   %+v\nRust %+v", id, want[id], got[id])
		}
	}
	items := func(store *state.Store) []string {
		var out []string
		rows, err := store.DB.QueryContext(t.Context(), `SELECT i.seq,i.op_id,i.kind,i.author_kind,i.body,i.targets,t.agent_id,t.trigger_seq,t.chain_root,t.chain_depth
			FROM crew_items i JOIN crew_turns t ON t.id=i.op_id WHERE i.kind='wake' ORDER BY i.op_id`)
		if err != nil {
			t.Fatal(err)
		}
		defer rows.Close()
		for rows.Next() {
			var seq, trigger, depth int64
			var op, kind, author, body, targets, agent, root string
			if err := rows.Scan(&seq, &op, &kind, &author, &body, &targets, &agent, &trigger, &root, &depth); err != nil {
				t.Fatal(err)
			}
			out = append(out, fmt.Sprint(op, kind, author, body, targets, agent, trigger == seq, root == op, depth))
		}
		return out
	}
	if want, got := items(goStore), items(rustStore); fmt.Sprint(want) != fmt.Sprint(got) || len(want) != 2 {
		t.Fatalf("wake items differ\nGo   %v\nRust %v", want, got)
	}
	p.recordState(goStore, `SELECT json_group_array(json_array(op_id,kind,author_kind,json(body),json(targets),agent_id,trigger_seq=seq,chain_root=op_id,chain_depth)) FROM (
		SELECT i.seq,i.op_id,i.kind,i.author_kind,i.body,i.targets,t.agent_id,t.trigger_seq,t.chain_root,t.chain_depth
		FROM crew_items i JOIN crew_turns t ON t.id=i.op_id WHERE i.kind='wake' ORDER BY i.op_id)`)
	p.recordState(goStore, `SELECT json_group_array(json_array(id,agent_id,thread_id,json_extract(spec,'$.schedule_key'),json_extract(spec,'$.name'),json_extract(spec,'$.kind'),json(json_extract(spec,'$.spec')),json_extract(spec,'$.rev'),json_extract(spec,'$.expires_at'),
		CASE WHEN id IN ('due-once','due-daily') THEN json_extract(runtime,'$.last_slot') ELSE coalesce(json_extract(runtime,'$.last_slot'),'') END,
		CASE WHEN id='due-daily' THEN strftime('%H:%M',json_extract(runtime,'$.next_due')/1000,'unixepoch') ELSE coalesce(json_extract(runtime,'$.next_due'),json_extract(spec,'$.next_due')) END,
		CASE WHEN id IN ('expired','later') THEN coalesce(json_extract(runtime,'$.last_status'),'') END,
		CASE WHEN id IN ('expired','later') THEN coalesce(json_extract(runtime,'$.enabled'),json_extract(spec,'$.enabled')) END
		)) FROM (SELECT * FROM crew_wakes WHERE account='owner-fixture' ORDER BY id)`)
}
