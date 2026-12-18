package integration

import (
	"context"
	"database/sql"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustWorkerRestartGoParity(t *testing.T) {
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
	line := "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"synthetic reply\"}}}\n"
	if err := os.WriteFile(fixture, []byte(line), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	type replayStep struct {
		goParityHTTP
		Worker  bool   `json:"worker,omitempty"`
		Fixture string `json:"fixture,omitempty"`
		Replies int    `json:"replies,omitempty"`
	}
	recording := goParityFixtureDir(t) != ""
	var observations []replayStep
	var nextFixture string
	var seed []string
	store := openCrewThreadStore(t, goHome)
	if _, err := store.DB.Exec("INSERT INTO git_identities(id,account,name) VALUES ('restart-git','owner@example.com','Fixture'),('other','member@example.com','Other Fixture')"); err != nil {
		t.Fatal(err)
	}
	if recording {
		seed = goParitySeedRows(t, store.DB, "sessions", "id,node_id,transport,started_by,account_private,archived_at")
		seed = append(seed, goParitySeedRows(t, store.DB, "git_identities", "id,account,name")...)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	const id = "session-restart-fixture"
	const base = "/api/sessions/" + id
	startReplayWorkers(t, id, goHome, rustHome)

	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status     int
		body, mime string
	}
	call := func(record network.NodeRecord, path, body, who string) reply {
		t.Helper()
		origin := "http://" + record.Address
		r, err := http.NewRequestWithContext(t.Context(), http.MethodPost, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		if who == "cli" {
			r.Header.Set("Authorization", "Bearer "+record.Secret)
		} else {
			if who != "no-origin" {
				r.Header.Set("Origin", origin)
			} else {
				who = "owner"
			}
			if who != "" {
				r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
			}
		}
		// Only operation_id in the request body may select the worker's restart key.
		if strings.Contains(path, "/restart") {
			r.Header.Set("Idempotency-Key", "ignored-browser-header")
		}
		response, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		if recording && record.Address == goRecord.Address {
			headers := make(map[string]string)
			for _, key := range []string{"Origin", "Cookie", "Authorization", "Idempotency-Key"} {
				if value := r.Header.Get(key); value != "" {
					header := strings.ReplaceAll(value, origin, "$ORIGIN")
					headers[key] = strings.ReplaceAll(header, record.Secret, "$NODE_TOKEN")
				}
			}
			step := replayStep{goParityHTTP: goParityHTTP{Method: "POST", Path: path, Input: body, Request: headers, Status: response.StatusCode,
				Headers: []string{response.Header.Get("Content-Type")}, Body: []string{string(data)}}, Fixture: nextFixture}
			if strings.HasSuffix(path, "/conversation/prompt") {
				// Prompt queue IDs are generated afresh. Capture the durable delivery below.
				step.Body = nil
			}
			observations = append(observations, step)
			nextFixture = ""
		}
		return reply{response.StatusCode, string(data), response.Header.Get("Content-Type")}
	}
	compare := func(path, body, who string, status int, wantBody string) {
		t.Helper()
		want, got := call(goRecord, path, body, who), call(rustRecord, path, body, who)
		if want.status != status || want.body != wantBody || got != want {
			t.Fatalf("%s expected %d and %q, Go %+v, Rust %+v", path, status, wantBody, want, got)
		}
	}
	const first = "{\"operation_id\":\"fixture-restart-001\"}"
	const second = "{\"operation_id\":\"fixture-restart-002\"}"
	const third = "{\"operation_id\":\"fixture-restart-003\"}"
	const recovery = "{\"operation_id\":\"fixture-restart-004\"}"
	const exists = "{\"restarted\":true}\n"
	compare(base+"/restart", first, "", 401, "login required\n")
	compare(base+"/restart", first, "no-origin", 403, "origin required\n")
	compare(base+"/restart", first, "member", 403, "read-only actor cannot modify this session\n")
	compare("/api/sessions/session-cancel-private/restart", first, "member", 404, "session not found\n")
	compare(base+"/restart?node=another-node", first, "owner", 400, "session belongs to another node\n")
	compare(base+"/restart", "{\"operation_id\":\"short\"}", "owner", 400, "restart requires a valid operation_id\n")
	compare(base+"/restart", first+"{}", "owner", 400, "expected one JSON object\n")
	compare("/api/sessions/session-cancel-archived/restart", first, "owner", 409, "archived\n")
	compare("/api/sessions/session-cancel-missing/restart", first, "owner", 502, "restart outcome unavailable; retry with the same operation_id\n")
	compare("/api/sessions/session-cancel-remote/restart", first, "owner", 502, "The machine is unavailable. Try again when it reconnects.\n")
	compare(base+"/restart", `{"operation_id":"fixture-restart-001","git_identity":"other"}`, "owner", 400, "git identity unavailable for this account\n")
	denials := len(observations)

	goStore, rustStore := openCrewThreadStore(t, goHome), openCrewThreadStore(t, rustHome)
	prompt := func(text string, count int) {
		t.Helper()
		for _, lane := range []struct {
			gateway network.NodeRecord
			db      *sql.DB
		}{{goRecord, goStore.Reader}, {rustRecord, rustStore.Reader}} {
			if got := call(lane.gateway, base+"/conversation/prompt", "{\"text\":\""+text+"\"}", "owner"); got.status != 200 {
				t.Fatalf("synthetic prompt was refused: %+v", got)
			}
			deadline := time.Now().Add(2 * time.Second)
			for {
				var replies int
				err := lane.db.QueryRowContext(t.Context(), "SELECT count(*) FROM conversation_events WHERE session_id=? AND kind='agent_message_chunk' AND body LIKE '%synthetic reply%'", id).Scan(&replies)
				if err != nil {
					t.Fatal(err)
				}
				if replies == count {
					break
				}
				if time.Now().After(deadline) {
					t.Fatalf("session %s has %d replies, want %d", id, replies, count)
				}
				time.Sleep(10 * time.Millisecond)
			}
			if recording && lane.gateway.Address == goRecord.Address {
				observations[len(observations)-1].Replies = count
			}
			info, err := session.StoredSession(t.Context(), lane.db, id)
			if err != nil || info.AgentSessionID != "test-session" || !info.EndedAt.IsZero() {
				t.Fatalf("session identity or lifecycle changed: %+v, %v", info, err)
			}
		}
	}
	prompt("before restart", 1)
	attempt := network.CrewAttemptID("synthetic-turn", 1)
	workerCall := func(home, method, path, key string, want int, body string) {
		t.Helper()
		worker, err := network.ReadWorkerRecord(home, id)
		if err != nil {
			t.Fatal(err)
		}
		response, err := network.WorkerRequest(t.Context(), worker, method, path, key, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		data, readErr := io.ReadAll(response.Body)
		response.Body.Close()
		if readErr != nil {
			t.Fatal(readErr)
		}
		if recording && home == goHome {
			observations = append(observations, replayStep{Worker: true, goParityHTTP: goParityHTTP{Method: method, Path: path, Input: body,
				Request: map[string]string{"Idempotency-Key": key, "Authorization": "Bearer $WORKER_TOKEN"}, Status: response.StatusCode,
				Headers: []string{response.Header.Get("Content-Type")}, Body: []string{string(data)}}})
		}
		if response.StatusCode != want {
			t.Fatalf("worker %s %s returned %d, want %d", method, path, response.StatusCode, want)
		}
	}
	for _, home := range []string{goHome, rustHome} {
		workerCall(home, http.MethodDelete, "/conversation/crew-attempts/"+attempt, "", 204, "")
	}
	// The replay adapter can only be recreated while its fixture exists. A cached
	// operation must continue succeeding after that file disappears.
	compare(base+"/restart", first, "owner", 200, exists)
	compare(base+"/restart", second, "cli", 200, exists)
	if err := os.Remove(fixture); err != nil {
		t.Fatal(err)
	}
	nextFixture = "remove"
	compare(base+"/restart", second, "owner", 200, exists)
	compare(base+"/restart", third, "owner", 409, "session restart was rejected\n")
	if err := os.WriteFile(fixture, []byte(line), 0600); err != nil {
		t.Fatal(err)
	}
	nextFixture = "restore"
	compare(base+"/restart", recovery, "owner", 200, exists)
	for _, lane := range []struct {
		home string
		db   *sql.DB
	}{{goHome, goStore.Reader}, {rustHome, rustStore.Reader}} {
		workerCall(lane.home, http.MethodPost, "/conversation/prompt", attempt, 200, "{\"text\":\"stale attempt\"}")
		var count int
		err := lane.db.QueryRowContext(t.Context(), "SELECT count(*) FROM conversation_events WHERE session_id=? AND json_extract(body, '$.payload.queueId')=? AND kind IN ('queued_prompt','prompt')", id, attempt).Scan(&count)
		if err != nil || count != 0 {
			t.Fatalf("restart revived a canceled Crew attempt: %d dispatch records, %v", count, err)
		}
	}
	prompt("after recovery", 2)
	const selectIdentity = `{"operation_id":"fixture-restart-select","git_identity":"restart-git"}`
	compare(base+"/restart", selectIdentity, "owner", 200, exists)
	compare(base+"/restart", selectIdentity, "owner", 200, exists)
	compare(base+"/restart", `{"operation_id":"fixture-restart-select","git_identity":""}`, "owner", 400, "this restart operation already selected another git identity\n")
	for _, store := range []*sql.DB{goStore.Reader, rustStore.Reader} {
		var picked string
		if err := store.QueryRow("SELECT git_identity FROM sessions WHERE id=?", id).Scan(&picked); err != nil || picked != "restart-git" {
			t.Fatalf("restart selected %q: %v", picked, err)
		}
	}
	compare(base+"/restart", `{"git_identity":""}`, "owner", 200, exists)
	recordGoParity(t, "restart.json", map[string]any{"sql": seed, "events": line, "denials": denials, "steps": observations, "attempt": attempt})
}

func startReplayWorkers(t *testing.T, id string, homes ...string) []func() {
	t.Helper()
	readyChecks := make([]func(), 0, len(homes))
	waits := make([]func(), 0, len(homes))
	for _, home := range homes {
		ctx, cancel := context.WithCancel(t.Context())
		ready := make(chan struct{})
		finished := make(chan struct{})
		var workerErr error
		directory := t.TempDir()
		owner := session.BrowserActor("owner@example.com")
		owner.Incarnation = "owner-fixture"
		launch := network.WorkerLaunch{
			Session:   session.SessionInfo{ID: id, Directory: directory, Harness: "codex", Mode: "default", StartedBy: &owner, ConversationState: "starting"},
			Program:   os.Args[0],
			Directory: directory,
			Transport: "acp",
		}
		go func() {
			_, workerErr = network.RunWorker(ctx, home, "test", launch, func(string) error {
				close(ready)
				return nil
			})
			close(finished)
		}()
		wait := func() {
			t.Helper()
			select {
			case <-finished:
				if workerErr != nil && !errors.Is(workerErr, context.Canceled) {
					t.Errorf("worker shutdown: %v", workerErr)
				}
			case <-time.After(5 * time.Second):
				t.Fatal("worker did not shut down")
			}
		}
		t.Cleanup(func() {
			cancel()
			wait()
		})
		waits = append(waits, wait)
		readyChecks = append(readyChecks, func() {
			t.Helper()
			select {
			case <-ready:
			case <-finished:
				t.Fatalf("worker exited before announcing: %v", workerErr)
			case <-time.After(5 * time.Second):
				t.Fatal("worker did not announce")
			}
		})
	}
	for _, check := range readyChecks {
		check()
	}
	return waits
}
