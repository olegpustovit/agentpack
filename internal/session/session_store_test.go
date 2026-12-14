package session_test

import (
	"context"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

const testBrowserEmail = "owner@example.com"

func TestSessionMetadataRoundTripAndUpdatesKeepNameAndVisibility(t *testing.T) {
	store := statetest.Open(t, t.TempDir())
	ctx := context.Background()
	now := time.Now().UTC()
	info := session.SessionInfo{ID: "session-test", LastUsed: now, StartedAt: now, Directory: "/project",
		FolderID: "folder", Name: "Review", DefinitionRoot: "/definitions", Harness: "codex",
		Mode: "review", Transport: "acp", AgentSessionID: "native", ConversationState: "idle",
		AgentCapabilities: &session.AgentCapabilities{LoadSession: true}, StartedBy: &session.Actor{Kind: "browser", User: testBrowserEmail, Node: "host"},
		State: session.TerminalState{Running: true, Rows: 24, Columns: 80, ExitCode: -1}}
	if err := session.UpsertSession(ctx, store.DB, info); err != nil {
		t.Fatal(err)
	}
	info.NodeID, _ = store.NodeID(ctx)
	got, err := session.StoredSession(ctx, store.Reader, info.ID)
	if err != nil || !reflect.DeepEqual(got, info) {
		t.Fatalf("round trip: %+v want %+v err=%v", got, info, err)
	}
	if _, err := store.DB.Exec("UPDATE sessions SET hidden=1 WHERE id=?", info.ID); err != nil {
		t.Fatal(err)
	}
	info.Name, info.ConversationState = "", "working"
	if err := session.UpsertSession(ctx, store.DB, info); err != nil {
		t.Fatal(err)
	}
	var name, email string
	var hidden int
	if err := store.Reader.QueryRow("SELECT name,hidden,owner_email FROM sessions WHERE id=?", info.ID).Scan(&name, &hidden, &email); err != nil || name != "Review" || hidden != 1 || email != testBrowserEmail {
		t.Fatalf("metadata update lost user changes: name=%q hidden=%d owner=%q err=%v", name, hidden, email, err)
	}
	if err := session.EndSession(ctx, store.DB, info.ID, info.State); err != nil {
		t.Fatal(err)
	}
	got, err = session.StoredSession(ctx, store.Reader, info.ID)
	var ended int64
	if err != nil || got.State.Running || store.Reader.QueryRow("SELECT ended_at FROM sessions WHERE id=?", info.ID).Scan(&ended) != nil || ended == 0 {
		t.Fatalf("session not ended: %+v ended=%d err=%v", got, ended, err)
	}
}

func TestEndedChatWithoutMessagesLeavesTheList(t *testing.T) {
	store := statetest.Open(t, t.TempDir())
	ctx := t.Context()
	for _, id := range []string{"session-empty", "session-used", "session-terminal"} {
		transport := "acp"
		if id == "session-terminal" {
			transport = ""
		}
		if err := session.UpsertSession(ctx, store.DB, session.SessionInfo{ID: id, Transport: transport, Directory: "/project", LastUsed: time.Now()}); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := store.DB.Exec(`INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-empty',1,'{"seq":1,"kind":"available_commands_update"}'),('session-used',1,'{"seq":1,"kind":"prompt","payload":{}}')`); err != nil {
		t.Fatal(err)
	}
	want := map[string]int{"session-empty": 1, "session-used": 0, "session-terminal": 0}
	for id, hidden := range want {
		if err := session.EndSession(ctx, store.DB, id, session.TerminalState{}); err != nil {
			t.Fatal(err)
		}
		var got int
		if err := store.Reader.QueryRow("SELECT hidden FROM sessions WHERE id=?", id).Scan(&got); err != nil || got != hidden {
			t.Fatalf("%s hidden=%d want %d err=%v", id, got, hidden, err)
		}
	}
}

func TestEndSessionRollsBackIfVisibilityWriteFails(t *testing.T) {
	store := statetest.Open(t, t.TempDir())
	ctx := t.Context()
	info := session.SessionInfo{ID: "session-rollback", Transport: "acp", ConversationState: "working", State: session.TerminalState{Running: true}}
	if err := session.UpsertSession(ctx, store.DB, info); err != nil {
		t.Fatal(err)
	}
	if _, err := store.DB.Exec(`CREATE TRIGGER reject_hide BEFORE UPDATE OF hidden ON sessions
 BEGIN SELECT RAISE(ABORT, 'could not hide session'); END`); err != nil {
		t.Fatal(err)
	}
	if err := session.EndSession(ctx, store.DB, info.ID, session.TerminalState{}); err == nil || !strings.Contains(err.Error(), "could not hide session") {
		t.Fatalf("visibility failure not returned: %v", err)
	}
	got, err := session.StoredSession(ctx, store.Reader, info.ID)
	if err != nil || !got.EndedAt.IsZero() || got.State != info.State || got.ConversationState != info.ConversationState {
		t.Fatalf("session partially ended: %+v, %v", got, err)
	}
}
