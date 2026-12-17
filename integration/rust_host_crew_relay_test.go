package integration

import (
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
)

func TestRustCrewRelayGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-relay-node")
	db := openCrewThreadStore(t, goHome)
	put := func(query string, args ...any) {
		t.Helper()
		if _, err := db.DB.Exec(query, args...); err != nil {
			t.Fatal(err)
		}
	}
	put(`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{"name":"Lead","harness":"codex"}')`)
	put(`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('relay','owner-fixture','fixture-relay-node','{"lead":"lead","rev":1}')`)
	put(`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('relay','lead','owner-fixture','{"active":true,"joined_seq":1}')`)
	put(`INSERT INTO sessions(id,node_id,transport,ended_at,last_seq,crew_link,started_by) VALUES ('session-relay','fixture-relay-node','acp',1,8,
	  '{"turn_chat":true,"thread_id":"relay","agent_id":"lead"}','{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true}')`)
	for i, event := range []struct{ kind, payload string }{
		{"prompt", `{"queueId":"crew-original"}`},
		{"agent_message_chunk", `{"text":{"text":"Owned by the dispatcher's turn."}}`},
		{"turn_end", `{"stopReason":"end_turn"}`},
		{"prompt", `{"queueId":"background-wake"}`},
		{"agent_message_chunk", `{"text":{"text":"Checking."}}`},
		{"agent_thought_chunk", `{"text":{"text":"Private reasoning."}}`},
		{"agent_message_chunk", `{"text":{"text":"Finished the follow-up."}}`},
		{"turn_end", `{"stopReason":"end_turn"}`},
	} {
		body := network.MustRawJSON(map[string]any{"seq": i + 1, "ts": i + 1, "kind": event.kind, "payload": json.RawMessage(event.payload)})
		put(`INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-relay',?,?)`, i+1, string(body))
	}
	if err := db.Close(); err != nil {
		t.Fatal(err)
	}
	startCrewThreadParity(t, root, goHome, rustHome, host, library)
	for _, home := range []string{goHome, rustHome} {
		store := openCrewThreadStore(t, home)
		deadline := time.Now().Add(4 * time.Second)
		for {
			items, _, err := store.CrewItems(t.Context(), "owner-fixture", "relay", 0, 100)
			if err != nil {
				t.Fatal(err)
			}
			if len(items) != 0 {
				if len(items) != 1 || items[0].OpID != "wake:session-relay:4" || items[0].AuthorID != "lead" || string(items[0].Body) != `{"text":"Finished the follow-up."}` {
					t.Fatalf("%s: unexpected relayed items: %+v", home, items)
				}
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: relay did not post the reply", home)
			}
			time.Sleep(40 * time.Millisecond)
		}
	}
}
