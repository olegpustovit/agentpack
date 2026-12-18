package integration

import (
	"bytes"
	"context"
	"crypto/subtle"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

const cancelFixtureID = "session-cancel-fixture"
const cancelQueueID = "fixture-cancel-queued"

func TestRustWorkerCancellationGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	recording := goParityFixtureDir(t) != ""
	var public, private []goParityHTTP
	var privateMu sync.Mutex
	var capture []func(goParityHTTP)
	if recording {
		capture = append(capture, func(step goParityHTTP) {
			privateMu.Lock()
			defer privateMu.Unlock()
			private = append(private, step)
		})
	}
	goWorker := startFixtureConversationWorker(t, strings.Repeat("a", 64), nil, capture...)
	putFixtureWorker(t, goHome, cancelFixtureID, goWorker.record)
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	rustWorker := startFixtureConversationWorker(t, strings.Repeat("b", 64), nil)
	putFixtureWorker(t, rustHome, cancelFixtureID, rustWorker.record)
	t.Cleanup(func() {
		for _, id := range []string{cancelFixtureID, "session-cancel-wrong-record", "session-cancel-alias", "session-cancel-redirect"} {
			_ = os.Remove(filepath.Join(rustHome, "network", "sessions", id, "worker.json"))
		}
	})

	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status     int
		body, mime string
	}
	call := func(record network.NodeRecord, method, path, body, who string) reply {
		t.Helper()
		origin := "http://" + record.Address
		r, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		switch who {
		case "cli":
			r.Header.Set("Authorization", "Bearer "+record.Secret)
		case "no-origin":
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		case "spoof-worker":
			r.Header.Set("Authorization", "Bearer "+rustWorker.record.Secret)
			r.Header.Set("Origin", origin)
		case "forwarded":
			r.Header.Set("Authorization", "Bearer "+record.Secret)
			r.Header.Set("X-Forwarded-Host", "outside.example")
		default:
			r.Header.Set("Origin", origin)
			if who != "" {
				r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: who})
			}
		}
		if method == http.MethodPost {
			r.Header.Set("Idempotency-Key", "cancel-fixture-request")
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
					value = strings.ReplaceAll(value, origin, "$ORIGIN")
					headers[key] = strings.ReplaceAll(value, record.Secret, "$NODE_TOKEN")
				}
			}
			if len(body) == 4097 && strings.TrimSpace(body) == "" {
				body = "$OVERSIZED_WHITESPACE"
			}
			public = append(public, goParityHTTP{Method: method, Path: path, Input: body, Request: headers, Status: response.StatusCode,
				Headers: []string{response.Header.Get("Content-Type")}, Body: []string{string(data)}})
		}
		return reply{response.StatusCode, string(data), response.Header.Get("Content-Type")}
	}
	compare := func(method, path, body, who string, status int, wantBody string) {
		t.Helper()
		want := call(goRecord, method, path, body, who)
		got := call(rustRecord, method, path, body, who)
		if want.status != status || got != want || got.body != wantBody {
			t.Fatalf("%s %s expected %d and %q\nGo   %+v\nRust %+v", method, path, status, wantBody, want, got)
		}
	}
	const base = "/api/sessions/"
	const cancel = base + cancelFixtureID + "/conversation/cancel"
	const queue = base + cancelFixtureID + "/conversation/queue/"
	compare("POST", cancel, "", "", 401, "login required\n")
	compare("POST", cancel, "", "no-origin", 403, "origin required\n")
	compare("POST", cancel, "", "member", 403, "read-only actor cannot modify this session\n")
	compare("DELETE", queue+cancelQueueID, "", "member", 403, "read-only actor cannot modify this session\n")
	compare("POST", cancel+"?node=foreign-fixture", "", "owner", 400, "session belongs to another node\n")
	compare("POST", base+"session-cancel-private/conversation/cancel", "", "member", 404, "session not found\n")
	compare("POST", base+"session-cancel-archived/conversation/cancel", "", "owner", 409, "archived\n")
	compare("POST", base+"session-cancel-missing/conversation/cancel", "", "owner", 404, "session unavailable\n")
	wrong := rustWorker.record
	putFixtureWorker(t, rustHome, "session-cancel-wrong-record", wrong)
	wrong = goWorker.record
	putFixtureWorker(t, goHome, "session-cancel-wrong-record", wrong)
	compare("POST", base+"session-cancel-wrong-record/conversation/cancel", "", "owner", 404, "session unavailable\n")
	compare("POST", base+"session-cancel-remote/conversation/cancel", "", "owner", 502, "The machine is unavailable. Try again when it reconnects.\n")
	denials := len(public)
	for _, tc := range []struct {
		path, who string
		status    int
	}{
		{cancel, "spoof-worker", 401},
		{cancel, "forwarded", 403},
		{base + "session-%2Fcancel/conversation/cancel", "owner", 404},
	} {
		if got := call(rustRecord, "POST", tc.path, "", tc.who); got.status != tc.status {
			t.Fatalf("unexpected result for %q: %+v", tc.path, got)
		}
	}
	workerFile := filepath.Join(rustHome, "network", "sessions", cancelFixtureID, "worker.json")
	if err := os.Chmod(workerFile, 0644); err != nil {
		t.Fatal(err)
	}
	if got := call(rustRecord, "POST", cancel, "", "owner"); got.status != 404 {
		t.Fatalf("nonprivate worker record was accepted: %+v", got)
	}
	if err := os.Chmod(workerFile, 0600); err != nil {
		t.Fatal(err)
	}
	alias := filepath.Join(rustHome, "network", "sessions", "session-cancel-alias")
	outside := filepath.Join(root, "outside")
	aliasRecord := rustWorker.record
	aliasRecord.ID = filepath.Base(alias)
	putFixtureWorker(t, outside, aliasRecord.ID, aliasRecord)
	if err := os.Symlink(filepath.Join(outside, "network", "sessions", aliasRecord.ID), alias); err != nil {
		t.Fatal(err)
	}
	if got := call(rustRecord, "POST", base+filepath.Base(alias)+"/conversation/cancel", "", "owner"); got.status != 404 {
		t.Fatalf("worker directory symlink was followed: %+v", got)
	}
	if goWorker.requests.Load() != 0 || rustWorker.requests.Load() != 0 {
		t.Fatal("an unauthorized or unavailable cancellation reached a live worker")
	}

	compare("POST", cancel, "{", "owner", 400, "invalid request\n")
	compare("POST", cancel, strings.Repeat(" ", 4097), "owner", 400, "invalid request\n")
	compare("POST", cancel, `{"subagent":"missing-child"}`, "owner", 400, "subagent cannot be cancelled\n")
	compare("DELETE", queue+cancelQueueID+"?node=fixture-cancel-node", "ignored body", "cli", 200, "{\"accepted\":true}\n")
	compare("DELETE", queue+cancelQueueID, "", "owner", 404, "prompt is not queued\n")
	for _, fixture := range []*fixtureConversationWorker{goWorker, rustWorker} {
		var removed int
		for _, entry := range fixture.log.Snapshot() {
			if entry.Kind == "dequeued_prompt" && string(entry.Payload) == `{"queueId":"fixture-cancel-queued","reason":"removed"}` {
				removed++
			}
		}
		if removed != 1 || fixture.cancels.Load() != 0 {
			t.Fatalf("queued cancellation removed %d prompts and canceled %d running turns", removed, fixture.cancels.Load())
		}
	}
	compare("POST", cancel, "{}", "owner", 200, "{\"cancelled\":true}\n")
	for _, fixture := range []*fixtureConversationWorker{goWorker, rustWorker} {
		select {
		case <-fixture.ended:
		case <-time.After(2 * time.Second):
			t.Fatal("authenticated cancellation did not stop the synthetic active prompt")
		}
		if fixture.cancels.Load() != 1 {
			t.Fatalf("running prompt received %d cancellations", fixture.cancels.Load())
		}
	}

	var redirected atomic.Int32
	target := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { redirected.Add(1) }))
	t.Cleanup(target.Close)
	redirect := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL, http.StatusTemporaryRedirect)
	}))
	t.Cleanup(redirect.Close)
	record := rustWorker.record
	record.ID, record.Address = "session-cancel-redirect", strings.TrimPrefix(redirect.URL, "http://")
	putFixtureWorker(t, rustHome, record.ID, record)
	if got := call(rustRecord, "POST", base+record.ID+"/conversation/cancel", "", "owner"); got.status != 502 || redirected.Load() != 0 {
		t.Fatalf("worker redirect was accepted or followed: %+v, %d target requests", got, redirected.Load())
	}
	if recording {
		store := openCrewThreadStore(t, goHome)
		seed := goParitySeedRows(t, store.DB, "sessions", "id,node_id,transport,started_by,account_private,archived_at")
		privateMu.Lock()
		recordGoParity(t, "cancel.json", map[string]any{"sql": seed, "public": public, "private": private, "cancels": goWorker.cancels.Load(), "denials": denials})
		privateMu.Unlock()
	}
}

type fixtureConversationWorker struct {
	record    network.WorkerRecord
	log       *acp.EventLog
	ended     <-chan struct{}
	delivered chan acp.PromptInput
	requests  atomic.Int32
	cancels   atomic.Int32
}

func startFixtureConversationWorker(t *testing.T, secret string, beforePrompt func(*http.Request), observe ...func(goParityHTTP)) *fixtureConversationWorker {
	t.Helper()
	started, stop, ended := make(chan struct{}), make(chan struct{}), make(chan struct{})
	var stopOnce sync.Once
	finish := func() { stopOnce.Do(func() { close(stop) }) }
	t.Cleanup(finish)
	fixture := &fixtureConversationWorker{log: acp.NewEventLog(0), ended: ended, delivered: make(chan acp.PromptInput, 8)}
	broker := acp.NewBroker(func(ctx context.Context, prompt acp.PromptInput) error {
		if prompt.Text != "fixture active prompt" {
			if prompt.QueueID == cancelQueueID {
				t.Error("removed fixture prompt reached the broker")
			}
			select {
			case fixture.delivered <- prompt:
			case <-ctx.Done():
			}
			return nil
		}
		close(started)
		select {
		case <-stop:
		case <-ctx.Done():
		}
		close(ended)
		return context.Canceled
	}, func(context.Context) error {
		fixture.cancels.Add(1)
		finish()
		return nil
	}, nil, nil)
	conv := network.NewConversationSession(fixture.log, broker)
	if _, _, err := conv.Submit(t.Context(), acp.PromptInput{Text: "fixture active prompt"}, false); err != nil {
		t.Fatal(err)
	}
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("synthetic prompt did not start")
	}
	if id, _, err := conv.Submit(t.Context(), acp.PromptInput{Text: "fixture queued prompt", QueueID: cancelQueueID}, false); err != nil || id != cancelQueueID {
		t.Fatalf("synthetic prompt did not queue: %q (%v)", id, err)
	}
	mux := http.NewServeMux()
	(&network.WorkerHTTP{Conversation: conv}).RegisterConversation(mux)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if subtle.ConstantTimeCompare([]byte(r.Header.Get("Authorization")), []byte("Bearer "+secret)) != 1 || r.Header.Get("Origin") != "" || r.Header.Get("Cookie") != "" {
			t.Error("worker received incorrect private authorization or browser credentials")
			http.Error(w, "worker authentication required", 401)
			return
		}
		if r.URL.Path == "/state" {
			network.WriteJSON(w, session.TerminalState{Running: true})
			return
		}
		fixture.requests.Add(1)
		if r.URL.Path == "/conversation/cancel" && r.Header.Get("Idempotency-Key") != "cancel-fixture-request" {
			t.Error("cancel lost its idempotency key")
		}
		if beforePrompt != nil && strings.HasPrefix(r.URL.Path, "/conversation/prompt") {
			beforePrompt(r)
		}
		if len(observe) == 0 {
			mux.ServeHTTP(w, r)
			return
		}
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
			return
		}
		r.Body = io.NopCloser(bytes.NewReader(body))
		out := httptest.NewRecorder()
		mux.ServeHTTP(out, r)
		input := string(body)
		if (len(input) == 4097 || len(input) == 1<<20+1) && strings.TrimSpace(input) == "" {
			input = "$OVERSIZED_WHITESPACE"
		}
		observe[0](goParityHTTP{Method: r.Method, Path: strings.TrimSuffix(r.URL.RequestURI(), "?"), Input: input,
			Request: map[string]string{"Idempotency-Key": r.Header.Get("Idempotency-Key")}, Status: out.Code,
			Headers: []string{out.Header().Get("Content-Type")}, Body: []string{out.Body.String()}})
		for key, values := range out.Header() {
			w.Header()[key] = values
		}
		w.WriteHeader(out.Code)
		_, _ = w.Write(out.Body.Bytes())
	}))
	t.Cleanup(server.Close)
	fixture.record = network.WorkerRecord{ID: cancelFixtureID, Address: strings.TrimPrefix(server.URL, "http://"), Secret: secret, PID: os.Getpid()}
	return fixture
}

func putFixtureWorker(t *testing.T, home, id string, record network.WorkerRecord) {
	t.Helper()
	directory := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(directory, 0700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(directory, record); err != nil {
		t.Fatal(err)
	}
}

func seedWorkerCancellation(t *testing.T, home string) {
	t.Helper()
	seedLifecycleState(t, home, "fixture-cancel-node")
	store := openCrewThreadStore(t, home)
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	for _, id := range []string{cancelFixtureID, "session-cancel-private", "session-cancel-archived", "session-cancel-missing", "session-cancel-wrong-record", "session-cancel-remote", "session-cancel-alias", "session-cancel-redirect"} {
		info := session.SessionInfo{ID: id, Transport: "acp", StartedBy: &owner, AccountPrivate: id == "session-cancel-private"}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	for _, stmt := range []string{
		"UPDATE sessions SET archived_at=1 WHERE id='session-cancel-archived'",
		"UPDATE sessions SET node_id='foreign-fixture' WHERE id='session-cancel-remote'",
	} {
		if _, err := store.DB.Exec(stmt); err != nil {
			t.Fatal(err)
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
}
