package network

import (
	"crypto/rand"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func testRememberACPConversationOwner(t *testing.T, home string, info session.SessionInfo, fallback string) error {
	t.Helper()
	store := statetest.Open(t, home)
	if info.ID == "" {
		info.ID = "session-" + rand.Text()
	}
	pending := info
	pending.AgentSessionID = ""
	if err := session.UpsertSession(t.Context(), store.DB, pending); err != nil {
		return err
	}
	return RememberACPConversationOwner(t.Context(), store, info, fallback)
}

func TestNativeOwnerClaimIsAtomicAndCreatesNoFiles(t *testing.T) {
	home, directory := t.TempDir(), t.TempDir()
	stores := []*state.Store{statetest.Open(t, home), statetest.Open(t, home)}
	folderID, err := FolderIdentity(directory)
	if err != nil {
		t.Fatal(err)
	}
	sessions := []session.SessionInfo{
		{ID: "session-first", Directory: directory, FolderID: folderID, Harness: "agent", Transport: "acp", StartedBy: &session.Actor{Kind: "browser", User: "first@example.com", Node: "host"}},
		{ID: "session-second", Directory: directory, FolderID: folderID, Harness: "cursor", Transport: "acp", StartedBy: &session.Actor{Kind: "browser", User: "second@example.com", Node: "host"}},
	}
	for i, info := range sessions {
		if err := session.UpsertSession(t.Context(), stores[i].DB, info); err != nil {
			t.Fatal(err)
		}
	}
	start := make(chan struct{})
	results := make(chan error, 2)
	for i, session := range sessions {
		go func() {
			<-start
			session.AgentSessionID = "native-shared"
			results <- RememberACPConversationOwner(t.Context(), stores[i], session, "")
		}()
	}
	close(start)
	won, denied := 0, 0
	for range 2 {
		switch err := <-results; {
		case err == nil:
			won++
		case errors.Is(err, ErrACPResumeDenied):
			denied++
		default:
			t.Fatal(err)
		}
	}
	if won != 1 || denied != 1 {
		t.Fatalf("owner claims: accepted=%d denied=%d", won, denied)
	}
	owner, found, err := ReadACPConversationOwner(t.Context(), stores[0], folderID, "cursor", "native-shared")
	if err != nil || !found || owner.User == "" {
		t.Fatalf("owner not durable: %+v %t %v", owner, found, err)
	}
	var count int
	if err := stores[0].Reader.QueryRow("SELECT count(*) FROM sessions WHERE agent_session_id='native-shared' AND owner_email=?", owner.User).Scan(&count); err != nil || count != 1 {
		t.Fatalf("native ownership was not atomic: %d %v", count, err)
	}
	if _, err := os.Stat(filepath.Join(home, "network", "acp-session-owners")); !os.IsNotExist(err) {
		t.Fatalf("ownership files were written: %v", err)
	}
}

func TestACPConversationOwnerPersistsStableIdentity(t *testing.T) {
	home := t.TempDir()
	directory := t.TempDir()
	folderID, err := FolderIdentity(directory)
	if err != nil {
		t.Fatal(err)
	}
	owner := session.Actor{Kind: "peer", User: "alice@example.com", Node: "old-name", StableNodeID: "stable-peer"}
	session := session.SessionInfo{
		Directory: directory, FolderID: folderID, Harness: "agent", Mode: "default",
		Transport: "acp", AgentSessionID: "agent-session-1", StartedBy: &owner,
	}
	if err := testRememberACPConversationOwner(t, home, session, ""); err != nil {
		t.Fatal(err)
	}
	got, found, err := ReadACPConversationOwner(t.Context(), statetest.Open(t, home), folderID, "cursor", session.AgentSessionID)
	if err != nil || !found || got != owner {
		t.Fatalf("owner = %+v, found=%t, err=%v", got, found, err)
	}
	if _, found, err := ReadACPConversationOwner(t.Context(), statetest.Open(t, home), folderID, "cursor", "other-session"); err != nil || found {
		t.Fatalf("other session owner found=%t, err=%v", found, err)
	}
}
