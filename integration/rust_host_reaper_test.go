package integration

import (
	"database/sql"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"testing"
	"time"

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
	if err := os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"), 0600); err != nil {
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
		{"session-reap-terminal", "", ""},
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
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	startCrewThreadParity(t, root, goHome, rustHome, host, library)
	for _, home := range []string{goHome, rustHome} {
		startReplayWorker(t, home, "session-reap-closed")
		db := openCrewThreadStore(t, home)
		// A close replicated from another machine: only the row changes here.
		if _, err := db.DB.Exec("UPDATE sessions SET closed_at=? WHERE id='session-reap-closed'", time.Now().UnixNano()); err != nil {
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
	ids := []string{"session-reap-starting", "session-reap-closed", "session-reap-terminal", "session-reap-working", "session-reap-settled"}
	goStore, rustStore := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)
	deadline := time.Now().Add(5 * time.Second)
	for {
		var goRows, rustRows []outcome
		for _, id := range ids {
			goRows, rustRows = append(goRows, read(goStore.Reader, id)), append(rustRows, read(rustStore.Reader, id))
		}
		reaped := goRows[1].ended && goRows[2].ended && goRows[3].state == "idle"
		if reaped && slices.Equal(goRows, rustRows) {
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
	}
}
