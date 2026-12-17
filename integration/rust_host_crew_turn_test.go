package integration

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

// TestRustCrewTurnGoParity runs a full Crew turn on each gateway with the replaying ACP agent: the
// dispatcher claims the posted turn, starts the agent's turn chat, admits its prompt and receipt,
// and posts the reply. A second post reuses the same chat.
func TestRustCrewTurnGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the native DB library and the Unix managed gateway fixture")
	}
	root := t.TempDir()
	for _, name := range []string{"HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
		"CODEX_HOME", "CLAUDE_CONFIG_DIR", "GROK_HOME", "OPENCODE_DATA_DIR", "AGENTPACK_HOME"} {
		t.Setenv(name, filepath.Join(root, "isolated", strings.ToLower(name)))
	}
	fixture := filepath.Join(root, "replay.jsonl")
	reply := "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"fixture <reply>\"}}}\n"
	if err := os.WriteFile(fixture, []byte(reply), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("TS_SOCKET", filepath.Join(root, "offline.sock"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-turn-node")
	store := openCrewThreadStore(t, goHome)
	for _, query := range []string{
		`INSERT INTO crew_agents(id,account,created_at,spec) VALUES ('lead','owner-fixture',1700000000000,'{"name":"Lead","harness":"codex","job":"Answer <briefly>","handles":["questions"],"builds":"ask","rev":3}')`,
		`INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES ('turns','owner-fixture',1700000000123,'','{"lead":"lead","title":"Turns","project_key":"example.com/p","rev":1}')`,
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('turns','lead','owner-fixture','{"active":true,"joined_seq":1,"rev":1}')`,
		`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets) VALUES ('turns',1,'fixture-earlier','owner-fixture',1700000000456,'owner','message','{"text":"earlier & <context>"}','[]')`,
	} {
		if _, err := store.DB.Exec(query); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 10 * time.Second}
	post := func(record network.NodeRecord, body string) {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+"/api/crew/threads/turns/items", strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		data, _ := io.ReadAll(response.Body)
		response.Body.Close()
		if response.StatusCode != http.StatusOK {
			t.Fatalf("post: %d %s", response.StatusCode, data)
		}
	}
	// Each side's turns, items, turn chats and prompts, with IDs, times and homes replaced.
	snapshot := func(home string, turns int) string {
		t.Helper()
		db := openCrewThreadStore(t, home)
		deadline := time.Now().Add(60 * time.Second)
		var rows []state.CrewTurn
		for {
			var err error
			rows, err = db.CrewTurns(t.Context(), "owner-fixture", "turns", "")
			if err != nil {
				t.Fatal(err)
			}
			done := len(rows) == turns
			for _, row := range rows {
				done = done && row.Status != "queued" && row.Status != "running"
			}
			if done {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: turns did not finish: %+v", home, rows)
			}
			time.Sleep(50 * time.Millisecond)
		}
		items, _, err := db.CrewItems(t.Context(), "owner-fixture", "turns", 0, 100)
		if err != nil {
			t.Fatal(err)
		}
		var replace []string
		add := func(value, placeholder string) {
			if value != "" {
				replace = append(replace, value, placeholder)
			}
		}
		add(home, "HOME")
		sessions := map[string]bool{}
		for i, row := range rows {
			add(row.ID, "TURN"+string(rune('0'+i)))
			add(row.SessionID, "CHAT")
			sessions[row.SessionID] = true
			if row.StartedAt == 0 || row.EndedAt < row.StartedAt {
				t.Fatalf("%s: turn times: %+v", home, row)
			}
			rows[i].StartedAt, rows[i].EndedAt = 1, 1
		}
		for i, item := range items {
			add(item.ID, "ITEM"+string(rune('0'+i)))
			items[i].At = 1
		}
		if len(sessions) != 1 {
			t.Fatalf("%s: turns used %d chats", home, len(sessions))
		}
		var chats []map[string]any
		for id := range sessions {
			var name, harness, directory, link, startedBy string
			var tools, codeMode, replaceShell bool
			if err := db.Reader.QueryRow("SELECT name,harness,directory,crew_link,started_by,tools,code_mode,replace_shell FROM sessions WHERE id=?", id).Scan(&name, &harness, &directory, &link, &startedBy, &tools, &codeMode, &replaceShell); err != nil {
				t.Fatal(err)
			}
			prompts, err := db.Reader.Query("SELECT json_extract(body,'$.payload.text.text') FROM conversation_events WHERE session_id=? AND kind='prompt' ORDER BY seq", id)
			if err != nil {
				t.Fatal(err)
			}
			var texts []string
			for prompts.Next() {
				var text string
				if err := prompts.Scan(&text); err != nil {
					t.Fatal(err)
				}
				texts = append(texts, text)
			}
			prompts.Close()
			chats = append(chats, map[string]any{"name": name, "harness": harness, "directory": directory, "crew_link": link,
				"started_by": startedBy, "tools": tools, "code_mode": codeMode, "replace_shell": replaceShell, "prompts": texts})
		}
		data, err := json.MarshalIndent(map[string]any{"turns": rows, "items": items, "chats": chats}, "", " ")
		if err != nil {
			t.Fatal(err)
		}
		return strings.NewReplacer(replace...).Replace(string(data))
	}
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		post(record, `{"op_id":"first","text":"Say <hi> & stop"}`)
	}
	goFirst, rustFirst := snapshot(goHome, 1), snapshot(rustHome, 1)
	if goFirst != rustFirst {
		t.Fatalf("first turn differs\nGo   %s\nRust %s", goFirst, rustFirst)
	}
	if !strings.Contains(goFirst, "fixture \\u003creply\\u003e") || !strings.Contains(goFirst, `"status": "completed"`) {
		t.Fatalf("turn did not post the reply: %s", goFirst)
	}
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		post(record, `{"op_id":"second","text":"again"}`)
	}
	goSecond, rustSecond := snapshot(goHome, 2), snapshot(rustHome, 2)
	if goSecond != rustSecond {
		t.Fatalf("second turn differs\nGo   %s\nRust %s", goSecond, rustSecond)
	}
}
