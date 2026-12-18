package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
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

func TestRustCrewTellGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires native DB and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	isolateCrewHome(t, root)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-tell-node")
	execCrew(t, goHome,
		`INSERT INTO crew_agents(id,account,spec) VALUES ('lead','owner-fixture','{"name":"Σketch","rev":1}'), ('shadow','owner-fixture','{"name":"Shadow","rev":1}')`,
		`INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('tell','owner-fixture','fixture-tell-node','{"lead":"lead","rev":1}')`,
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('tell','lead','owner-fixture','{"active":true,"joined_seq":1}')`,
		`INSERT INTO sessions(id,node_id,name,title,transport,tools,started_by,last_seq) VALUES ('session-tell','fixture-tell-node','Owner chat','Owner chat','acp',1,'{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true}',1)`,
	)
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 4 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	const chat = "session-tell"
	for _, home := range []string{goHome, rustHome} {
		root := filepath.Join(home, "network", "sessions", chat)
		if err := os.MkdirAll(root, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(root, "tools.token"), []byte(chat+".fixture-secret"), 0600); err != nil {
			t.Fatal(err)
		}
	}
	call := func(record network.NodeRecord) struct {
		Content []struct{ Text string }
		IsError bool
	} {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), http.MethodPost, "http://"+record.Address+"/mcp", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"tell_agent","arguments":{"agent":"@ςketch","text":"Check this"}}}`))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer "+chat+".fixture-secret")
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		if err != nil {
			t.Fatal(err)
		}
		var response struct {
			Result struct {
				Content []struct{ Text string }
				IsError bool
			}
		}
		if res.StatusCode != 200 || json.Unmarshal(data, &response) != nil || len(response.Result.Content) != 1 {
			t.Fatalf("tell_agent: %d %s", res.StatusCode, data)
		}
		return response.Result
	}
	for i, lane := range []struct {
		home string
		node network.NodeRecord
	}{{goHome, goRecord}, {rustHome, rustRecord}} {
		// A message from another agent can't supply the person's @mention.
		execCrew(t, lane.home, `INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-tell',1,'{"seq":1,"kind":"prompt","payload":{"from":{"name":"someone else"},"mentions":[{"id":"lead"}]}}')`)
		if denied := call(lane.node); !denied.IsError || !strings.Contains(denied.Content[0].Text, "name @Σketch in their own message") {
			t.Fatalf("tell_agent accepted a third party mention or returned an unexpected error: %+v", denied)
		}
		store := openCrewThreadStore(t, lane.home)
		if _, err := store.DB.Exec("UPDATE sessions SET conversation_state='starting' WHERE id=?", chat); err != nil {
			t.Fatal(err)
		}
		origin := "http://" + lane.node.Address
		req, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+"/api/sessions/"+chat+"/conversation/prompt", strings.NewReader(`{"text":"(@Shadow) and @Shadow_2 are ignored. Please tell @ςketch to check this."}`))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", origin)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Idempotency-Key", "owner-fixture-queue")
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		data, err := io.ReadAll(res.Body)
		res.Body.Close()
		if err != nil || res.StatusCode != 200 {
			t.Fatalf("queue owner mention: %d %s (%v)", res.StatusCode, data, err)
		}
		var mentions string
		if err := store.Reader.QueryRow(`SELECT json_extract(body,'$.payload.mentions') FROM conversation_events WHERE session_id=? AND kind='queued_prompt'`, chat).Scan(&mentions); err != nil || mentions != `[{"id":"lead","name":"Σketch"}]` {
			t.Fatalf("owner mention in the transcript: %q (%v)", mentions, err)
		}
		var got map[string]any
		for range 2 {
			result := call(lane.node)
			if result.IsError || json.Unmarshal([]byte(result.Content[0].Text), &got) != nil || got["status"] != "posted" || got["seq"] != float64(1) || got["link"] != "/agents/t/tell" {
				t.Fatalf("tell_agent result: %+v", result)
			}
		}
		var op, body, remainingText string
		if err := store.Reader.QueryRow("SELECT i.op_id,i.body,p.text FROM crew_items i JOIN crew_tell_posts p ON p.op_id=i.op_id WHERE i.thread_id='tell' AND i.seq=1").Scan(&op, &body, &remainingText); err != nil || remainingText != "" {
			t.Fatalf("tell_agent delivery %d: %v", i, err)
		}
		var entry map[string]string
		if json.Unmarshal([]byte(body), &entry) != nil || !reflect.DeepEqual(entry, map[string]string{"text": "Check this\n\nFrom [Owner chat](/sessions/fixture-tell-node/session-tell)"}) || !strings.HasPrefix(op, "tell-") {
			t.Fatalf("unexpected delivered post: %s %s", op, body)
		}
		var posts int
		if err := store.Reader.QueryRow("SELECT count(*) FROM crew_items WHERE thread_id='tell' AND op_id GLOB 'tell-*'").Scan(&posts); err != nil || posts != 1 {
			t.Fatalf("expected one post after retry, got %d: %v", posts, err)
		}
	}
}
