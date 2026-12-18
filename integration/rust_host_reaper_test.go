package integration

import (
	"database/sql"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustReaperGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root := t.TempDir()
	fixture := filepath.Join(root, "replay.jsonl")
	const events = "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"
	if err := os.WriteFile(fixture, []byte(events), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_REAP_INTERVAL", "100ms")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-reaper-node")
	store := openCrewThreadStore(t, goHome)
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	old := time.Now().Add(-time.Hour)
	for _, row := range []struct{ id, transport, state string }{
		{"session-reap-starting", "acp", "starting"},
		{"session-reap-closed", "acp", "idle"},
		{"session-reap-dead-agent", "acp", "idle"},
		{"session-reap-terminal", "", ""},
		{"session-reap-stale-endpoint", "", ""},
		{"session-reap-working", "acp", "working"},
		{"session-reap-settled", "acp", "idle"},
	} {
		info := session.SessionInfo{ID: row.id, Directory: root, Harness: "codex", Mode: "default", Transport: row.transport, ConversationState: row.state, StartedBy: &owner, LastUsed: old}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, statement := range []string{
		"UPDATE sessions SET last_used=? WHERE id IN ('session-reap-terminal','session-reap-starting')",
		"UPDATE sessions SET ended_at=? WHERE id IN ('session-reap-working','session-reap-settled')",
	} {
		if _, err := store.DB.Exec(statement, old.UnixNano()); err != nil {
			t.Fatal(err)
		}
	}
	recording := goParityFixtureDir(t) != ""
	var seed []string
	if recording {
		seed = goParitySeedRows(t, store.DB, "sessions", "id,node_id,directory,harness,mode,transport,conversation_state,state,started_by,last_used,ended_at")
		for i, query := range seed {
			seed[i] = strings.NewReplacer("'"+root+"'", "'$DIR'", fmt.Sprint(old.UnixNano()), "$OLD").Replace(query)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	startCrewThreadParity(t, root, goHome, rustHome, host, library)
	for _, home := range []string{goHome, rustHome} {
		startReplayWorkers(t, "session-reap-closed", home)
		db := openCrewThreadStore(t, home)
		// A close replicated from another machine: only the row changes here.
		if _, err := db.DB.Exec("UPDATE sessions SET closed_at=? WHERE id='session-reap-closed'", time.Now().UnixNano()); err != nil {
			t.Fatal(err)
		}
		const dead = "session-reap-dead-agent"
		const stale = "session-reap-stale-endpoint"
		secret := strings.Repeat("a", 64)
		staleDir := filepath.Join(home, "network", "sessions", stale)
		if err := os.MkdirAll(staleDir, 0700); err != nil {
			t.Fatal(err)
		}
		if err := network.PublishWorkerEndpoint(staleDir, network.WorkerRecord{ID: stale, Address: "127.0.0.1:1", PID: 2147483647, Secret: secret}); err != nil {
			t.Fatal(err)
		}
		worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Authorization") != "Bearer "+secret {
				http.Error(w, "unauthorized", http.StatusUnauthorized)
				return
			}
			switch r.Method + " " + r.URL.Path {
			case "GET /state":
				network.WriteJSON(w, session.TerminalState{})
			case "POST /stop":
				if err := session.EndSession(r.Context(), db.DB, dead, session.TerminalState{}); err != nil {
					t.Error(err)
					http.Error(w, "end failed", http.StatusInternalServerError)
					return
				}
				network.WriteJSON(w, map[string]bool{"stopped": true})
			default:
				http.NotFound(w, r)
			}
		}))
		t.Cleanup(worker.Close)
		directory := filepath.Join(home, "network", "sessions", dead)
		if err := os.MkdirAll(directory, 0700); err != nil {
			t.Fatal(err)
		}
		if err := network.PublishWorkerEndpoint(directory, network.WorkerRecord{ID: dead, Address: worker.Listener.Addr().String(), Secret: secret}); err != nil {
			t.Fatal(err)
		}
	}
	type outcome struct {
		ended, hidden bool
		state, events string
	}
	stamp := regexp.MustCompile(`"ts":[0-9]+|"trace_id":"[0-9a-f]+"`)
	read := func(db *sql.DB, id string) outcome {
		t.Helper()
		var out outcome
		var ended int64
		if err := db.QueryRow("SELECT ended_at,hidden,conversation_state FROM sessions WHERE id=?", id).Scan(&ended, &out.hidden, &out.state); err != nil {
			t.Fatal(err)
		}
		out.ended = ended > 0
		rows, err := db.Query("SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq", id)
		if err != nil {
			t.Fatal(err)
		}
		defer rows.Close()
		for rows.Next() {
			var body string
			if err := rows.Scan(&body); err != nil {
				t.Fatal(err)
			}
			out.events += stamp.ReplaceAllString(body, `"ts":0`) + "\n"
		}
		return out
	}
	ids := []string{"session-reap-starting", "session-reap-closed", "session-reap-terminal", "session-reap-working", "session-reap-settled", "session-reap-dead-agent", "session-reap-stale-endpoint"}
	goStore, rustStore := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)
	deadline := time.Now().Add(5 * time.Second)
	for {
		var goRows, rustRows []outcome
		for _, id := range ids {
			goRows, rustRows = append(goRows, read(goStore.Reader, id)), append(rustRows, read(rustStore.Reader, id))
		}
		reaped := goRows[1].ended && goRows[2].ended && goRows[3].state == "idle" && goRows[5].ended && strings.Contains(goRows[5].events, "The agent stopped unexpectedly") && goRows[6].ended
		if reaped && slices.Equal(goRows, rustRows) {
			if recording {
				outcomes := make(map[string]any, len(ids))
				for i, id := range ids {
					outcomes[id] = map[string]any{"ended": goRows[i].ended, "hidden": goRows[i].hidden, "state": goRows[i].state, "events": goRows[i].events}
				}
				recordGoParity(t, "reaper.json", map[string]any{"node": "fixture-reaper-node", "sql": seed, "outcomes": outcomes})
			}
			break
		}
		if time.Now().After(deadline) {
			for i := range ids {
				if goRows[i] != rustRows[i] || !reaped {
					t.Errorf("%s (reaped %v):\nGo   %v %v %s %q\nRust %v %v %s %q", ids[i], reaped, goRows[i].ended, goRows[i].hidden, goRows[i].state, goRows[i].events, rustRows[i].ended, rustRows[i].hidden, rustRows[i].state, rustRows[i].events)
				}
			}
			t.FailNow()
		}
		time.Sleep(20 * time.Millisecond)
	}
	for _, home := range []string{goHome, rustHome} {
		waitWorkerGone(t, home, "session-reap-closed")
		waitWorkerGone(t, home, "session-reap-stale-endpoint")
	}
}

func TestRustAutoResumeGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root := t.TempDir()
	fixture := filepath.Join(root, "replay.jsonl")
	const events = "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"
	if err := os.WriteFile(fixture, []byte(events), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node = "fixture-auto-resume-node"
	seedLifecycleState(t, goHome, node)
	store := openCrewThreadStore(t, goHome)
	identity, err := network.FolderIdentity(root)
	if err != nil {
		t.Fatal(err)
	}
	const id = "session-22222222222222222222222222222222"
	owner := session.BrowserActor("owner@example.com")
	owner.Incarnation = "owner-fixture"
	if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
		ID: id, Directory: root, FolderID: identity, Harness: "codex", Mode: "default",
		Transport: "acp", AgentSessionID: "test-session", ConversationState: "working", StartedBy: &owner,
	}); err != nil {
		t.Fatal(err)
	}
	endedAt := time.Now().UnixNano()
	if _, err := store.DB.Exec("UPDATE sessions SET ended_at=?,last_seq=1 WHERE id=?", endedAt, id); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,1,?)", id,
		`{"seq":1,"ts":1000,"kind":"prompt","payload":{"text":{"text":"Interrupted"}}}`); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec(`INSERT INTO node_settings(node_id,key,value) VALUES (?,'sharing','{"enabled":false}')`, node); err != nil {
		t.Fatal(err)
	}
	recording := goParityFixtureDir(t) != ""
	var seed []string
	if recording {
		seed = goParitySeedRows(t, store.DB, "sessions", "id,node_id,directory,folder_id,harness,mode,transport,agent_session_id,conversation_state,started_by,ended_at,last_seq,state")
		seed[0] = strings.NewReplacer("'"+root+"'", "'$DIR'", "'"+identity+"'", "'$FOLDER'", fmt.Sprint(endedAt), "$ENDED").Replace(seed[0])
		seed = append(seed, goParitySeedRows(t, store.DB, "node_settings", "node_id,key,value")...)
		seed = append(seed, goParitySeedRows(t, store.DB, "conversation_events", "session_id,seq,body")...)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	startCrewThreadParity(t, root, goHome, rustHome, host, library)
	stopAtCleanup(t, []string{goHome, rustHome}, id)
	for _, home := range []string{goHome, rustHome} {
		db := openCrewThreadStore(t, home).Reader
		deadline := time.Now().Add(5 * time.Second)
		for {
			var state string
			var ended int64
			var prompts int
			if err := db.QueryRow(`SELECT conversation_state,ended_at,(SELECT count(*) FROM conversation_events
				WHERE session_id=sessions.id AND kind='prompt' AND json_extract(body,'$.payload.text.text')
				LIKE 'Your last turn was cut off%') FROM sessions WHERE id=?`, id).Scan(&state, &ended, &prompts); err != nil {
				t.Fatal(err)
			}
			if ended == 0 && state == "idle" && prompts == 1 {
				if recording && home == goHome {
					const query = `SELECT json_array(conversation_state,ended_at,(SELECT count(*) FROM conversation_events WHERE session_id=sessions.id AND kind='prompt' AND json_extract(body,'$.payload.text.text') LIKE 'Your last turn was cut off%'), (SELECT json_group_array(json_extract(body,'$.payload.text.text')) FROM conversation_events WHERE session_id=sessions.id AND kind='agent_message_chunk')) FROM sessions WHERE id='session-22222222222222222222222222222222'`
					var result string
					if err := db.QueryRow(query).Scan(&result); err != nil {
						t.Fatal(err)
					}
					recordGoParity(t, "auto-resume.json", map[string]any{"node": node, "sql": seed, "events": events, "query": query, "want": json.RawMessage(result)})
				}
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s did not resume once (state %q, ended %d, prompts %d)", home, state, ended, prompts)
			}
			time.Sleep(20 * time.Millisecond)
		}
	}
}
