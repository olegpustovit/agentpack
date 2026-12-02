package gateway

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

// After a sign-in, only the running chats of that agent whose last word was a sign-in request restart.
func TestSignInRestartsTheChatsThatWaitedForIt(t *testing.T) {
	home := t.TempDir()
	auth, err := testGatewayAuth(t, home)
	if err != nil {
		t.Fatal(err)
	}
	g := &Gateway{store: auth.store, auth: auth, options: GatewayOptions{Home: home}}
	var mu sync.Mutex
	var restarted []string
	chat := func(id, harness string, notice map[string]any) {
		t.Helper()
		secret := strings.Repeat("s", 64)
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			switch r.URL.Path {
			case "/state":
				network.WriteJSON(w, session.TerminalState{Running: true, ExitCode: -1})
			case "/restart":
				mu.Lock()
				restarted = append(restarted, id)
				mu.Unlock()
				network.WriteJSON(w, map[string]bool{"restarted": true})
			}
		}))
		t.Cleanup(server.Close)
		data, _ := json.Marshal(network.WorkerRecord{ID: id, Secret: secret, Address: strings.TrimPrefix(server.URL, "http://")})
		directory := filepath.Join(home, "network", "sessions", id)
		if err := os.MkdirAll(directory, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(directory, "worker.json"), data, 0600); err != nil {
			t.Fatal(err)
		}
		if err := session.UpsertSession(t.Context(), auth.store.DB, session.SessionInfo{ID: id, Harness: harness, Transport: "acp"}); err != nil {
			t.Fatal(err)
		}
		notice["sessionUpdate"] = "notice"
		entries := []acp.LogEntry{{Seq: 1, Kind: "notice", Payload: network.MustRawJSON(notice)}}
		if err := network.PersistConversationChangesSince(t.Context(), auth.store.DB, id, acp.LogChanges{Entries: entries, LastSeq: 1}, 0, false); err != nil {
			t.Fatal(err)
		}
	}
	chat("session-waiting", "claude", map[string]any{"code": "auth_required", "harness": "claude"})
	chat("session-other-agent", "codex", map[string]any{"code": "auth_required", "harness": "codex"})
	chat("session-unrelated", "claude", map[string]any{"title": "Interrupted to steer"})
	chat("session-older-adapter", "claude", map[string]any{"title": "The agent could not run this prompt", "description": `{"code":-32000,"message":"Authentication required"}`})
	chat("session-revoked-fragment", "claude", map[string]any{"title": "Could not start claude", "description": `your refresh token was revoked. Please log out and sign in again.\n\nYou have been logged out. Please try again."}.`})
	chat("session-revoked-unrelated-title", "claude", map[string]any{"title": "Interrupted to steer", "description": `your refresh token was revoked.`})
	for _, kind := range []string{"agent_message_chunk", "tool_call", "notice", "turn_end"} {
		id := "session-followed-by-" + kind
		chat(id, "claude", map[string]any{"code": "auth_required"})
		entries := []acp.LogEntry{{Seq: 2, Kind: kind, Payload: json.RawMessage(`{}`)}}
		if err := network.PersistConversationChangesSince(t.Context(), auth.store.DB, id, acp.LogChanges{Entries: entries, LastSeq: 2}, 1, false); err != nil {
			t.Fatal(err)
		}
	}
	chat("session-launcher-alias", "agent", map[string]any{"code": "auth_required"})
	queue := obs.NewQueue()
	g.reloadSignedOutChats(obs.WithSink(t.Context(), queue, obs.Metadata{}), "claude", [32]byte{1})
	slices.Sort(restarted)
	want := []string{"session-followed-by-turn_end", "session-older-adapter", "session-revoked-fragment", "session-waiting"}
	if !slices.Equal(restarted, want) {
		t.Fatalf("restarted %v", restarted)
	}
	// Every round asks again; a chat restarts once per sign-in, so a dead one cannot loop.
	g.reloadSignedOutChats(t.Context(), "claude", [32]byte{1})
	if len(restarted) != len(want) {
		t.Fatalf("restarted again on the same sign-in: %v", restarted)
	}
	g.reloadSignedOutChats(t.Context(), "claude", [32]byte{2})
	if len(restarted) != 2*len(want) {
		t.Fatalf("a new sign-in did not restart the waiting chats: %v", restarted)
	}
	g.reloadSignedOutChats(t.Context(), "cursor", [32]byte{1})
	if len(restarted) != 2*len(want)+1 || restarted[len(restarted)-1] != "session-launcher-alias" {
		t.Fatalf("cursor sign-in missed its launcher alias: %v", restarted)
	}
	for len(queue.Events) > 0 {
		if event := <-queue.Events; event.Level == "error" {
			t.Fatalf("recorded failure: %v", event.Attrs)
		}
	}
}

// A chat that could not start without the sign-in starts once it arrives; one refused long ago waits for a message.
func TestSignInStartsAChatThatCouldNotStartWithoutIt(t *testing.T) {
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 2)
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	folder := seedFolder(t, home)
	for _, id := range []string{"session-refused", "session-refused-long-ago"} {
		stuckChat(t, g, folder, id) // ended in 1970
		appendStoredEvent(t, g, id, "notice", network.MustRawJSON(map[string]any{"sessionUpdate": "notice", "code": "auth_required", "harness": "claude"}))
	}
	if _, err := g.store.DB.Exec("UPDATE sessions SET ended_at=? WHERE id='session-refused'", session.SessionTimestamp(time.Now())); err != nil {
		t.Fatal(err)
	}
	g.reloadSignedOutChats(t.Context(), "claude", [32]byte{1})
	g.starting.Wait()
	if got := <-launched; got.ID != "session-refused" {
		t.Fatalf("started %s", got.ID)
	}
	select {
	case got := <-launched:
		t.Fatalf("started a chat refused long ago: %s", got.ID)
	default:
	}
}
