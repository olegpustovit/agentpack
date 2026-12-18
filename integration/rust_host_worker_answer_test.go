package integration

import (
	"bytes"
	"context"
	"fmt"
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

func TestRustWorkerAnswerGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires the real DB dylib and Unix managed gateway fixture")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	var recordedWorker []goParityHTTP
	var workerMu sync.Mutex
	recording := os.Getenv("AGENTPACK_RECORD_PARITY") != ""
	var captureWorker atomic.Bool
	captureWorker.Store(recording)
	const first, next, question = "permission-first", "permission-next", "elicitation-first"
	type lane struct {
		name    string
		node    network.NodeRecord
		broker  *acp.Broker
		log     *acp.EventLog
		entered chan struct{}
		release func()
		calls   atomic.Int32
		worker  network.WorkerRecord
	}
	startWorker := func(home, name, secret string) *lane {
		entered, unblock := make(chan struct{}), make(chan struct{})
		l := &lane{name: name, entered: entered, release: sync.OnceFunc(func() { close(unblock) }), log: acp.NewEventLog(0)}
		l.broker = acp.NewBroker(nil, nil, func(ctx context.Context, id, option string) error {
			if id != first {
				return nil
			}
			if option != "allow" {
				return fmt.Errorf("unexpected fixture option")
			}
			close(entered)
			select {
			case <-unblock:
				return nil
			case <-ctx.Done():
				return ctx.Err()
			}
		}, nil)
		for _, id := range []string{first, next, question} {
			if err := l.broker.Begin(id); err != nil {
				t.Fatal(err)
			}
		}
		mux := http.NewServeMux()
		(&network.WorkerHTTP{Conversation: network.NewConversationSession(l.log, l.broker)}).RegisterConversation(mux)
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Authorization") != "Bearer "+secret || r.Header.Get("Origin") != "" || r.Header.Get("Cookie") != "" {
				t.Error("worker received invalid credentials")
				http.Error(w, "worker authentication required", 401)
				return
			}
			if r.URL.Path == "/state" {
				network.WriteJSON(w, session.TerminalState{Running: true})
				return
			}
			l.calls.Add(1)
			if !captureWorker.Load() || name != "Go" {
				mux.ServeHTTP(w, r)
				return
			}
			body, err := io.ReadAll(r.Body)
			if err != nil {
				t.Error(err)
				return
			}
			r.Body = io.NopCloser(bytes.NewReader(body))
			workerMu.Lock()
			index := len(recordedWorker)
			recordedWorker = append(recordedWorker, goParityHTTP{Method: r.Method, Path: strings.TrimSuffix(r.URL.RequestURI(), "?"), Input: string(body)})
			workerMu.Unlock()
			out := httptest.NewRecorder()
			mux.ServeHTTP(out, r)
			workerMu.Lock()
			recordedWorker[index].Status = out.Code
			recordedWorker[index].Headers = []string{out.Header().Get("Content-Type")}
			recordedWorker[index].Body = []string{out.Body.String()}
			workerMu.Unlock()
			for k, values := range out.Header() {
				w.Header()[k] = values
			}
			w.WriteHeader(out.Code)
			_, _ = w.Write(out.Body.Bytes())
		}))
		t.Cleanup(server.Close)
		t.Cleanup(l.release)
		l.worker = network.WorkerRecord{ID: cancelFixtureID, Address: strings.TrimPrefix(server.URL, "http://"), Secret: secret, PID: os.Getpid()}
		putFixtureWorker(t, home, cancelFixtureID, l.worker)
		return l
	}
	goLane := startWorker(goHome, "Go", strings.Repeat("a", 64))
	goNode, rustNode := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	rustLane := startWorker(rustHome, "Rust", strings.Repeat("b", 64))
	goLane.node, rustLane.node = goNode, rustNode
	remote := rustLane.worker
	remote.ID = "session-cancel-remote"
	putFixtureWorker(t, rustHome, remote.ID, remote)
	t.Cleanup(func() {
		for _, id := range []string{cancelFixtureID, remote.ID} {
			_ = os.Remove(filepath.Join(rustHome, "network", "sessions", id, "worker.json"))
		}
	})
	client := &http.Client{Timeout: 8 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		code              int
		body, contentType string
	}
	type result struct {
		reply reply
		err   error
	}
	call := func(l *lane, method, path, body, actor string) result {
		origin := "http://" + l.node.Address
		r, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			return result{err: err}
		}
		switch actor {
		case "cli":
			r.Header.Set("Authorization", "Bearer "+l.node.Secret)
		case "anonymous":
			r.Header.Set("Origin", origin)
		case "owner", "member":
			r.Header.Set("Origin", origin)
			r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: actor})
		}
		res, err := client.Do(r)
		if err != nil {
			return result{err: err}
		}
		defer res.Body.Close()
		data, err := io.ReadAll(res.Body)
		return result{reply{res.StatusCode, string(data), res.Header.Get("Content-Type")}, err}
	}
	must := func(r result) reply {
		t.Helper()
		if r.err != nil {
			t.Fatal(r.err)
		}
		return r.reply
	}
	var before, after []goParityHTTP
	var afterRace bool
	var raceFixture []goParityHTTP
	recordRequest := func(method, path, body, actor string, reply reply) goParityHTTP {
		headers := map[string]string{}
		if actor == "cli" {
			headers["Authorization"] = "Bearer $NODE_TOKEN"
		} else if actor != "" {
			headers["Origin"] = "$ORIGIN"
			if actor != "anonymous" {
				headers["Cookie"] = "agentpack_session=" + actor
			}
		}
		if len(body) == 1<<20+1 && strings.TrimSpace(body) == "" {
			body = "$OVERSIZED_WHITESPACE"
		}
		return goParityHTTP{Method: method, Path: path, Input: body, Request: headers, Status: reply.code,
			Headers: []string{reply.contentType}, Body: []string{reply.body}}
	}
	compare := func(path, body, actor string, code int) {
		t.Helper()
		goReply := must(call(goLane, "POST", path, body, actor))
		rustReply := must(call(rustLane, "POST", path, body, actor))
		if goReply.code != code || rustReply != goReply {
			t.Fatalf("%s expected %d, Go %+v, Rust %+v", path, code, goReply, rustReply)
		}
		if recording {
			step := recordRequest("POST", path, body, actor, goReply)
			if afterRace {
				after = append(after, step)
			} else {
				before = append(before, step)
			}
		}
	}
	const base = "/api/sessions/" + cancelFixtureID + "/conversation/"
	const allow = `{"request_id":"permission-first","option_id":"allow"}`
	const deny = `{"request_id":"permission-first","option_id":"deny"}`
	const answer = `{"elicitation_id":"elicitation-first","value":"fixture answer"}`
	compare(base+"permission", allow, "", 403)
	compare(base+"permission", allow, "anonymous", 401)
	compare(base+"permission", allow, "member", 403)
	compare(base+"elicitation", answer, "member", 403)
	compare(base+"permission?node=foreign-fixture", allow, "owner", 400)
	compare("/api/sessions/session-cancel-archived/conversation/permission", allow, "owner", 409)
	compare("/api/sessions/"+remote.ID+"/conversation/elicitation?node=foreign-fixture", answer, "owner", 502)
	if goLane.calls.Load() != 0 || rustLane.calls.Load() != 0 {
		t.Fatal("unauthorized dispatch reached a worker")
	}
	compare(base+"permission", "{}", "owner", 400)
	compare(base+"elicitation", "{}", "owner", 400)
	priorCalls := rustLane.calls.Load()
	// Go may open an upstream request before rejecting the oversized body.
	captureWorker.Store(false)
	compare(base+"elicitation", strings.Repeat(" ", 1<<20+1), "owner", 502)
	captureWorker.Store(recording)
	if rustLane.calls.Load() != priorCalls {
		t.Fatal("oversized answer reached the Rust worker")
	}

	type raceResult struct{ duplicate, winner, stale, next reply }
	race := func(l *lane) raceResult {
		defer l.release()
		won := make(chan result, 1)
		go func() { won <- call(l, "POST", base+"permission", allow, "owner") }()
		select {
		case <-l.entered:
		case early := <-won:
			t.Fatalf("%s first answer returned early: %+v", l.name, early)
		case <-time.After(4 * time.Second):
			t.Fatalf("%s answer did not reach broker", l.name)
		}
		duplicate := must(call(l, "POST", base+"permission", deny, "cli"))
		health := must(call(l, "GET", "/healthz", "", ""))
		if health.code != 200 {
			t.Fatalf("%s stopped serving health: %+v", l.name, health)
		}
		l.release()
		winner := must(<-won)
		wait := func(id, want string) {
			t.Helper()
			ctx, cancel := context.WithTimeout(t.Context(), time.Second)
			defer cancel()
			value, err := l.broker.Wait(ctx, id)
			if err != nil || value != want {
				t.Fatalf("%s broker answer for %s = %q, %v", l.name, id, value, err)
			}
		}
		wait(first, "allow")
		l.broker.End(first)
		stale := must(call(l, "POST", base+"permission", deny, "owner"))
		const nextAnswer = `{"request_id":"permission-next","option_id":"allow-next"}`
		second := must(call(l, "POST", base+"permission", nextAnswer, "cli"))
		wait(next, "allow-next")
		if recording && l == goLane {
			raceFixture = []goParityHTTP{
				recordRequest("POST", base+"permission", allow, "owner", winner),
				recordRequest("POST", base+"permission", deny, "cli", duplicate),
				recordRequest("GET", "/healthz", "", "", health),
				recordRequest("POST", base+"permission", deny, "owner", stale),
				recordRequest("POST", base+"permission", nextAnswer, "cli", second),
			}
		}
		return raceResult{duplicate, winner, stale, second}
	}
	want, got := race(goLane), race(rustLane)
	if want != got || got.duplicate.code != 409 || got.winner.code != 200 || got.stale.code != 409 || got.next.code != 200 {
		t.Fatalf("permission race differs, Go %+v, Rust %+v", want, got)
	}
	afterRace = true
	compare(base+"elicitation", answer, "owner", 200)
	compare(base+"elicitation", answer, "cli", 409)
	var goCounts map[string]int
	for _, l := range []*lane{goLane, rustLane} {
		ctx, cancel := context.WithTimeout(t.Context(), time.Second)
		value, err := l.broker.Wait(ctx, question)
		cancel()
		if err != nil || value != "fixture answer" {
			t.Fatalf("%s elicitation answer = %q, %v", l.name, value, err)
		}
		counts := map[string]int{}
		for _, entry := range l.log.Snapshot() {
			counts[entry.Kind]++
		}
		if counts["permission_result"] != 2 || counts["elicitation_result"] != 1 {
			t.Fatalf("%s logged %v", l.name, counts)
		}
		if l == goLane {
			goCounts = counts
		}
	}
	if recording {
		store := openCrewThreadStore(t, goHome)
		seed := goParitySeedRows(t, store.DB, "sessions", "id,node_id,transport,started_by,account_private,archived_at")
		workerMu.Lock()
		defer workerMu.Unlock()
		recordGoParity(t, "answer.json", map[string]any{"before": before, "race": raceFixture, "after": after,
			"worker": recordedWorker, "sql": seed, "result_counts": goCounts})
	}
}
