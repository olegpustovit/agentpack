package integration

import (
	"context"
	"database/sql"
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
	if err := os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"reply\"}}}\n"), 0600); err != nil {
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
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	if err := session.UpsertSession(t.Context(), store.DB, session.SessionInfo{ID: "session-start-known", Directory: project, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", StartedBy: &owner, LastUsed: time.Unix(1700000000, 0)}); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 10 * time.Second}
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
	compare := func(body string, status int) string {
		t.Helper()
		goStatus, goBody := call(goRecord, body)
		rustStatus, rustBody := call(rustRecord, body)
		goBody, rustBody = clean(goBody), clean(rustBody)
		if goStatus != status || rustStatus != goStatus || rustBody != goBody {
			t.Fatalf("%s: want %d\nGo   %d %q\nRust %d %q", body, status, goStatus, goBody, rustStatus, rustBody)
		}
		return goBody
	}
	const id = "session-0123456789abcdef0123456789abcdef"
	start := `{"id":"` + id + `","directory":"` + project + `","harness":"codex","mode":"default","transport":"acp","name":"Start <one>","first_message":"hello <world>"}`
	compare(`{"id":"session-bad","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+root+`/missing","harness":"codex","mode":"default","transport":"acp"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","name":"`+strings.Repeat("x", 81)+`"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","model":" padded"}`, 400)
	compare(`{"id":"`+id+`","directory":"`+project+`","harness":"codex","mode":"default","transport":"acp","unknown":1}`, 400)
	stopAtCleanup(t, []string{goHome, rustHome}, id)
	compare(start, 200)
	compare(strings.Replace(start, "hello", "other", 1), 409)
	// Both workers start from the queued first message.
	for _, home := range []string{goHome, rustHome} {
		db := openCrewThreadStore(t, home)
		deadline := time.Now().Add(5 * time.Second)
		for {
			var state, native string
			var ended int64
			if err := db.Reader.QueryRow("SELECT conversation_state,ended_at,agent_session_id FROM sessions WHERE id=?", id).Scan(&state, &ended, &native); err != nil && err != sql.ErrNoRows {
				t.Fatal(err)
			}
			// The fixture agent ends its first turn at once: compare settled chats, never a working one.
			if state == "idle" {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s: chat did not start (state %q, ended %d)", home, state, ended)
			}
			time.Sleep(20 * time.Millisecond)
		}
		var first string
		if err := db.Reader.QueryRow("SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq LIMIT 1", id).Scan(&first); err != nil {
			t.Fatal(err)
		}
		if !strings.Contains(first, `"kind":"queued_prompt"`) || !strings.Contains(first, `"queueId":"0123456789abcdef0123456789abcdef"`) {
			t.Fatalf("%s first event: %s", home, first)
		}
	}
	// A replayed start answers the stored row.
	compare(start, 200)

	// Every chat agent starts the same way on both gateways.
	for i, harness := range []string{"claude", "codex", "opencode", "cursor", "grok", "omp", "agy"} {
		chat := fmt.Sprintf("session-%032x", i+1)
		stopAtCleanup(t, []string{goHome, rustHome}, chat)
		compare(`{"id":"`+chat+`","directory":"`+project+`","harness":"`+harness+`","mode":"default","transport":"acp"}`, 200)
	}

	// Stop, then resume with a message; tools and the agent switch.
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
	path = "/api/sessions/" + id + "/tools"
	compare(`{"enabled":false}`, 200)
	compare(`{"enabled":"x"}`, 400)
	path = "/api/sessions/" + id + "/resume"
	compare(`{"text":1}`, 400)
	compare(`{"text":"again"}`, 200)
	compare(`{"text":"again"}`, 409)
	path = "/api/sessions/" + id + "/harness"
	compare(`{"harness":"nobody"}`, 400)
	path = "/api/sessions/session-unknown/resume"
	compare(`{}`, 404)
}

// stopAtCleanup stops a started chat's worker before its home is removed, so no ap-host outlives the test.
func stopAtCleanup(t *testing.T, homes []string, id string) {
	t.Cleanup(func() {
		for _, home := range homes {
			// A worker refuses to stop while its agent starts, so ask until it has gone.
			for deadline := time.Now().Add(5 * time.Second); ; time.Sleep(50 * time.Millisecond) {
				_ = network.StopWorker(context.Background(), home, id)
				if _, err := network.ReadWorkerRecord(home, id); err != nil {
					break
				}
				if time.Now().After(deadline) {
					t.Errorf("worker %s in %s did not stop", id, home)
					break
				}
			}
		}
	})
}
