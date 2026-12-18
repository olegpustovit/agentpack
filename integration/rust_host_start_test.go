package integration

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustSessionStartGoParity(t *testing.T) {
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
	project := filepath.Join(root, "project")
	if err := os.Mkdir(project, 0700); err != nil {
		t.Fatal(err)
	}
	identity, err := network.FolderIdentity(project)
	if err != nil {
		t.Fatal(err)
	}
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-start-node")
	store := openCrewThreadStore(t, goHome)
	owner := session.BrowserActor("owner@example.com")
	owner.Incarnation = "owner-fixture"
	if _, err := store.DB.Exec("INSERT INTO git_identities(id,account,name) VALUES ('fixture-git',?,'Fixture'),('other-git','member@example.com','Other Fixture')", owner.User); err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{ID: "session-start-known", Directory: project, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", StartedBy: &owner, LastUsed: time.Unix(1700000000, 0)}); err != nil {
		t.Fatal(err)
	}
	const sourceID = "session-private-fork-source"
	if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{
		ID: sourceID, Directory: project, FolderID: identity, Harness: "codex", Mode: "default",
		Transport: "acp", StartedBy: &owner, AgentSessionID: "fixture-native-source", AccountPrivate: true,
	}); err != nil {
		t.Fatal(err)
	}
	if err := session.EndSession(t.Context(), store.DB, sourceID, session.TerminalState{}); err != nil {
		t.Fatal(err)
	}
	const fields = "id,node_id,name,title,directory,folder_id,harness,mode,transport,agent_session_id,account_private,started_by,last_used,last_seq,last_event_at,started_at,ended_at,turns,tools,conversation_state,state,git_identity,project_key,project_origin,code_mode,replace_shell"
	const id = "session-0123456789abcdef0123456789abcdef"
	recording := goParityFixtureDir(t) != ""
	var setup, ended []string
	hostname, _ := os.Hostname()
	normalize := strings.NewReplacer(root, "$ROOT", "'"+identity+"'", "'$FOLDER_ID'", "\""+identity+"\"", "\"$FOLDER_ID\"",
		"\"node\":\""+hostname+"\"", "\"node\":\"$HOSTNAME\"")
	seedRows := func(db *sql.DB, table, columns, onlyID string) []string {
		rows := goParitySeedRows(t, db, table, columns)
		selected := rows[:0]
		for _, row := range rows {
			if onlyID == "" || strings.Contains(row, "VALUES ('"+onlyID+"',") {
				selected = append(selected, normalize.Replace(row))
			}
		}
		return selected
	}
	if recording {
		setup = append(seedRows(store.DB, "sessions", fields, ""), seedRows(store.DB, "git_identities", "id,account,name", "")...)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 10 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	path := "/api/sessions"
	call := func(record network.NodeRecord, body string) (int, string) {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), "POST", origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, _ := io.ReadAll(response.Body)
		return response.StatusCode, string(data)
	}
	// Times differ by when each gateway handled the request, and the fake ACP agent names its
	// native session only in Go's in-process worker.
	stamps := regexp.MustCompile(`"(last_used|started_at|last_event_at|ended_at)":"[^"]*"`)
	native := regexp.MustCompile(`"agent_session_id":"[^"]*",("agent_capabilities":\{[^}]*\},)?`)
	clean := func(body string) string { return native.ReplaceAllString(stamps.ReplaceAllString(body, "$1"), "") }
	group := "validation"
	observed := map[string][]goParityHTTP{}
	compare := func(body string, status int) string {
		t.Helper()
		goStatus, goBody := call(goRecord, body)
		rustStatus, rustBody := call(rustRecord, body)
		goBody, rustBody = clean(goBody), clean(rustBody)
		if goStatus != status || rustStatus != goStatus || rustBody != goBody {
			t.Fatalf("%s: want %d\nGo   %d %q\nRust %d %q", body, status, goStatus, goBody, rustStatus, rustBody)
		}
		if recording {
			observed[group] = append(observed[group], goParityHTTP{Method: "POST", Path: path, Input: normalize.Replace(body),
				Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=owner"}, Status: goStatus, Headers: []string{}, Body: []string{normalize.Replace(goBody)}})
		}
		return goBody
	}
	const firstImages = `,"first_images":[{"name":"fixture.txt","data":"ZXhhbXBsZQ=="}]`
	{
		const id = "session-0123456789abcdef0123456789abcdee"
		// A regular file blocks the claimed session's blob directory on both hosts.
		for _, home := range []string{goHome, rustHome} {
			dir := filepath.Join(home, "network", "sessions", id)
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "blobs"), nil, 0600); err != nil {
				t.Fatal(err)
			}
		}
		input := `{"id":"` + id + `","directory":"` + project + `","harness":"codex","mode":"default","transport":"acp"` + firstImages + "}"
		for range 2 {
			if body := compare(input, 200); !strings.Contains(body, `"exit_code":1`) || !strings.Contains(body, `"conversation_state":"idle"`) || !strings.Contains(body, "ended_at") {
				t.Fatalf("expected the ended chat: %s", body)
			}
		}
		for _, home := range []string{goHome, rustHome} {
			reader := openCrewThreadStore(t, home).Reader
			var payload string
			if err := reader.QueryRow(`SELECT json_extract(body,'$.payload') FROM conversation_events WHERE session_id=? AND kind='notice'`, id).Scan(&payload); err != nil {
				t.Fatal(err)
			}
			var notice map[string]string
			if err := json.Unmarshal([]byte(payload), &notice); err != nil {
				t.Fatal(err)
			}
			if notice["title"] != "Could not start codex" || notice["description"] != "The attached files could not be saved. Start the chat again." || notice["severity"] != "error" || notice["sessionUpdate"] != "notice" || len(notice["trace_id"]) != 32 || notice["code"] != "" {
				t.Fatalf("%s incorrect failure notice: %s", home, payload)
			}
			var sequence string
			if err := reader.QueryRow(`SELECT group_concat(kind, ',') FROM (SELECT kind FROM conversation_events WHERE session_id=? ORDER BY seq)`, id).Scan(&sequence); err != nil {
				t.Fatal(err)
			}
			if sequence != "queued_prompt,notice,agent_exit" {
				t.Fatalf("%s failure events: %s", home, sequence)
			}
		}
	}
	start := `{"id":"` + id + `","directory":"` + project + `","harness":"codex","mode":"default","transport":"acp","name":"Start <one>","first_message":"hello <world>","git_identity":"fixture-git"` + firstImages + "}"
	compare(`{"id":"session-bad","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+root+`/missing","harness":"codex","mode":"default","transport":"acp"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","name":"`+strings.Repeat("x", 81)+`"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","model":" padded"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","unknown":1}`, 400)
	compare(strings.Replace(start, "fixture-git", "other-git", 1), 400)
	stopAtCleanup(t, []string{goHome, rustHome}, id)
	group = "start"
	compare(start, 200)
	compare(strings.Replace(start, "hello", "other", 1), 409)
	// Both workers start from the queued first message.
	var firstEvent json.RawMessage
	for _, home := range []string{goHome, rustHome} {
		db := openCrewThreadStore(t, home)
		sha := fmt.Sprintf("%x", sha256.Sum256([]byte("example")))
		data, err := network.ReadSessionBlob(filepath.Join(home, "network", "sessions", id), sha)
		if err != nil || string(data) != "example" {
			t.Fatalf("%s first attachment: %q, %v", home, data, err)
		}
		// A starting worker can briefly publish idle before replaying its queued prompt.
		awaitStart(t, db.Reader, id, 1)
		var first string
		if err := db.Reader.QueryRow("SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq LIMIT 1", id).Scan(&first); err != nil {
			t.Fatal(err)
		}
		if !strings.Contains(first, `"kind":"queued_prompt"`) || !strings.Contains(first, `"queueId":"0123456789abcdef0123456789abcdef"`) {
			t.Fatalf("%s first event: %s", home, first)
		}
		if home == goHome && recording {
			firstEvent = json.RawMessage(first)
		}
	}
	// A replayed start answers the stored row.
	compare(start, 200)

	// Every chat agent starts the same way on both gateways.
	for i, harness := range []string{"claude", "codex", "opencode", "cursor", "grok", "omp", "agy"} {
		group = "agent-" + harness
		chat := fmt.Sprintf("session-%032x", i+1)
		stopAtCleanup(t, []string{goHome, rustHome}, chat)
		compare(`{"id":"`+chat+`","directory":"`+project+`","harness":"`+harness+`","mode":"default","transport":"acp"}`, 200)
	}

	// Stop, then resume with a message; tools and the agent switch.
	group = "stop"
	path = "/api/sessions/" + id + "/stop"
	compare("", 200)
	for _, home := range []string{goHome, rustHome} {
		waitWorkerGone(t, home, id)
		db := openCrewThreadStore(t, home)
		deadline := time.Now().Add(5 * time.Second)
		for {
			var ended int64
			if err := db.Reader.QueryRow("SELECT ended_at FROM sessions WHERE id=?", id).Scan(&ended); err != nil {
				t.Fatal(err)
			}
			if ended > 0 {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: chat did not end", home)
			}
			time.Sleep(20 * time.Millisecond)
		}
	}
	if recording {
		db := openCrewThreadStore(t, goHome)
		ended = append(seedRows(db.DB, "sessions", fields, id), seedRows(db.DB, "conversation_events", "session_id,seq,body", id)...)
		ended = append(ended, seedRows(db.DB, "git_identities", "id,account,name", "")...)
	}
	group = "resume"
	path = "/api/sessions/" + id + "/tools"
	compare(`{"enabled":false}`, 200)
	compare(`{"enabled":"x"}`, 400)
	path = "/api/sessions/" + id + "/resume"
	compare(`{"text":1}`, 400)
	compare(`{"text":"again"}`, 200)
	compare(`{"text":"again"}`, 409)
	for _, home := range []string{goHome, rustHome} {
		awaitStart(t, openCrewThreadStore(t, home).Reader, id, 2)
	}
	path = "/api/sessions/" + id + "/harness"
	compare(`{"harness":"nobody"}`, 400)
	if switched := compare(`{"harness":"grok"}`, 200); !strings.Contains(switched, `"harness":"grok"`) {
		t.Fatalf("switched session still has its original harness: %s", switched)
	}
	path = "/api/sessions/session-unknown/resume"
	compare(`{}`, 404)
	const forkID = "session-11111111111111111111111111111111"
	group = "fork"
	stopAtCleanup(t, []string{goHome, rustHome}, forkID)
	path = "/api/sessions/" + sourceID + "/fork"
	if forked := compare(`{"id":"`+forkID+`","name":"Private fork"}`, 200); !strings.Contains(forked, `"account_private":true`) {
		t.Fatalf("the fork lost the source chat's privacy: %s", forked)
	}
	for _, home := range []string{goHome, rustHome} {
		db := openCrewThreadStore(t, home).Reader
		awaitStart(t, db, id, 2)
	}
	// The replay agent in the Go worker has no native fork method. This case proves the gateway
	// claim and privacy flags. Wait for the Rust replay worker so cleanup can stop it.
	awaitStart(t, openCrewThreadStore(t, rustHome).Reader, forkID, 0)
	recordGoParity(t, "start.json", map[string]any{"sql": setup, "ended": ended, "events": events, "steps": observed, "queued_prompt": firstEvent})
}

func awaitStart(t *testing.T, db *sql.DB, id string, completedTurns int) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for {
		var state string
		var ended int64
		var turns int
		if err := db.QueryRow(`SELECT conversation_state,ended_at,(SELECT count(*) FROM conversation_events
			WHERE session_id=sessions.id AND kind='turn_end') FROM sessions WHERE id=?`, id).Scan(&state, &ended, &turns); err != nil && err != sql.ErrNoRows {
			t.Fatal(err)
		}
		if state == "idle" && ended == 0 && turns >= completedTurns {
			return
		}
		if ended > 0 || time.Now().After(deadline) {
			var description string
			_ = db.QueryRow(`SELECT coalesce(json_extract(body, '$.payload.description'), '') FROM conversation_events
				WHERE session_id=? AND kind='notice' ORDER BY seq DESC LIMIT 1`, id).Scan(&description)
			t.Fatalf("%s did not settle (state %q, ended %d, turns %d of %d, notice %q)", id, state, ended, turns, completedTurns, description)
		}
		time.Sleep(20 * time.Millisecond)
	}
}

// stopAtCleanup stops a started chat's worker before its home is removed, so no ap-host outlives the test.
func stopAtCleanup(t *testing.T, homes []string, id string) {
	t.Cleanup(func() {
		for _, home := range homes {
			stopFixtureWorker(t, home, id)
		}
	})
}

func stopFixtureWorker(t *testing.T, home, id string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	// A worker refuses to stop while its agent starts, so ask until it has gone.
	for ; ; time.Sleep(20 * time.Millisecond) {
		record, err := network.ReadWorkerRecord(home, id)
		// HTTP-only fixtures publish an endpoint with no worker process to stop.
		if err != nil || record.PID <= 0 {
			return
		}
		stopErr := network.StopWorker(ctx, home, id)
		if ctx.Err() != nil {
			t.Errorf("worker %s in %s did not stop: %v", id, home, stopErr)
			return
		}
	}
}
