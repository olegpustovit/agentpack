package integration

import (
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/network"
)

func TestRustWorkerPromptGoParity(t *testing.T) {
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
	var observationsMu sync.Mutex
	var public, race, worker []goParityHTTP
	var health goParityHTTP
	const sameKey = "fixture-prompt-same-001"
	const rustPromptLimit = 8
	type lane struct {
		name    string
		worker  *fixtureConversationWorker
		record  network.NodeRecord
		arrived chan struct{}
		release chan struct{}
	}
	startWorker := func(home, name, secret string) *lane {
		var observe []func(goParityHTTP)
		if recording && name == "Go" {
			observe = append(observe, func(step goParityHTTP) {
				observationsMu.Lock()
				defer observationsMu.Unlock()
				worker = append(worker, step)
			})
		}
		l := &lane{name: name, arrived: make(chan struct{}, rustPromptLimit), release: make(chan struct{})}
		l.worker = startFixtureConversationWorker(t, strings.Repeat(secret, 64), func(r *http.Request) {
			if r.Header.Get("Idempotency-Key") == sameKey {
				l.arrived <- struct{}{}
				select {
				case <-l.release:
				case <-r.Context().Done():
				}
			}
		}, observe...)
		putFixtureWorker(t, home, cancelFixtureID, l.worker.record)
		return l
	}
	goLane := startWorker(goHome, "Go", "a")
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	rustLane := startWorker(rustHome, "Rust", "b")
	goLane.record, rustLane.record = goRecord, rustRecord
	remote := rustLane.worker.record
	remote.ID = "session-cancel-remote"
	putFixtureWorker(t, rustHome, remote.ID, remote)
	t.Cleanup(func() {
		for _, id := range []string{cancelFixtureID, remote.ID} {
			_ = os.Remove(filepath.Join(rustHome, "network", "sessions", id, "worker.json"))
		}
	})

	client := &http.Client{Timeout: 12 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	type reply struct {
		status     int
		body, mime string
	}
	call := func(l *lane, method, path, body, who, key string) (reply, error) {
		origin := "http://" + l.record.Address
		r, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			return reply{}, err
		}
		if who == "cli" {
			r.Header.Set("Authorization", "Bearer "+l.record.Secret)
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
		if key != "" {
			r.Header.Set("Idempotency-Key", key)
		}
		r.Header.Set("X-Agentpack-From", `{"session":"other","task":"fake","kind":"ask"}`)
		r.Header.Set("X-Agentpack-Mentions", `[{"id":"fake","name":"Spoof"}]`)
		response, err := client.Do(r)
		if err != nil {
			return reply{}, err
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if recording && l == goLane && err == nil {
			headers := make(map[string]string)
			for _, key := range []string{"Origin", "Cookie", "Authorization", "Idempotency-Key", "X-Agentpack-From", "X-Agentpack-Mentions"} {
				if value := r.Header.Get(key); value != "" {
					value = strings.ReplaceAll(value, origin, "$ORIGIN")
					headers[key] = strings.ReplaceAll(value, l.record.Secret, "$NODE_TOKEN")
				}
			}
			if len(body) == 1<<20+1 && strings.TrimSpace(body) == "" {
				body = "$OVERSIZED_WHITESPACE"
			}
			step := goParityHTTP{Method: method, Path: path, Input: body, Request: headers, Status: response.StatusCode, Headers: []string{response.Header.Get("Content-Type")}, Body: []string{string(data)}}
			observationsMu.Lock()
			switch {
			case key == sameKey:
				race = append(race, step)
			case path == "/healthz":
				health = step
			default:
				public = append(public, step)
			}
			observationsMu.Unlock()
		}
		return reply{response.StatusCode, string(data), response.Header.Get("Content-Type")}, err
	}
	mustCall := func(l *lane, method, path, body, who, key string) reply {
		t.Helper()
		result, err := call(l, method, path, body, who, key)
		if err != nil {
			t.Fatal(err)
		}
		return result
	}
	compare := func(path, body, who, key string, status int, wantBody string) {
		t.Helper()
		want := mustCall(goLane, "POST", path, body, who, key)
		got := mustCall(rustLane, "POST", path, body, who, key)
		if want.status != status || want.body != wantBody || got != want {
			t.Fatalf("%s expected %d and %q, Go %+v, Rust %+v", path, status, wantBody, want, got)
		}
	}
	const base = "/api/sessions/"
	const conversation = base + cancelFixtureID + "/conversation"
	const prompt = conversation + "/prompt"
	const body = `{"text":"  fixture repeated  "}`
	compare(prompt, body, "", "", 401, "login required\n")
	compare(prompt, body, "no-origin", "", 403, "origin required\n")
	compare(prompt, body, "member", "", 403, "read-only actor cannot modify this session\n")
	compare(prompt+"?node=foreign-fixture", body, "owner", "", 400, "session belongs to another node\n")
	compare(base+"session-cancel-private/conversation/prompt", body, "member", "", 404, "session not found\n")
	compare(base+"session-cancel-archived/conversation/prompt", body, "owner", "", 409, "archived\n")
	compare(base+"session-cancel-missing/conversation/prompt", body, "owner", "", 404, "session unavailable\n")
	compare(base+remote.ID+"/conversation/prompt?node=foreign-fixture", body, "owner", "", 502, "The machine is unavailable. Try again when it reconnects.\n")
	if goLane.worker.requests.Load() != 0 || rustLane.worker.requests.Load() != 0 {
		t.Fatal("an unauthorized or unavailable prompt reached the worker")
	}

	denials := len(public)
	for _, l := range []*lane{goLane, rustLane} {
		t.Run(l.name+"/concurrent", func(t *testing.T) {
			release := sync.OnceFunc(func() { close(l.release) })
			defer release()
			count := 2
			if l == rustLane {
				count = rustPromptLimit
			}
			type result struct {
				reply
				err error
			}
			responses := make(chan result, count)
			actors := []string{"owner", "cli"}
			client.CloseIdleConnections()
			start := make(chan struct{})
			var ready sync.WaitGroup
			ready.Add(count)
			for i := range count {
				go func() {
					ready.Done()
					<-start
					r, err := call(l, "POST", prompt, body, actors[i%len(actors)], sameKey)
					responses <- result{r, err}
				}()
			}
			ready.Wait()
			close(start)
			deadline := time.After(4 * time.Second)
			for i := range count {
				select {
				case <-l.arrived:
				case r := <-responses:
					t.Fatalf("prompt replied before reaching the worker: %+v", r)
				case <-deadline:
					t.Fatalf("only %d of %d concurrent prompts reached the worker", i, count)
				}
			}
			if got, err := call(l, "GET", "/healthz", "", "", ""); err != nil || got.status != 200 {
				t.Fatalf("gateway was not responsive during dispatch: %+v, %v", got, err)
			}
			if l == rustLane {
				before := l.worker.requests.Load()
				got, err := call(l, "POST", prompt, body, "owner", "fixture-prompt-overflow")
				if err != nil || got.status != 503 || l.worker.requests.Load() != before {
					t.Fatalf("gateway did not refuse a prompt at capacity: %+v, %v", got, err)
				}
			}
			// Release the HTTP handlers into the real worker queue at once.
			release()
			for range count {
				r := <-responses
				if r.err != nil || r.reply != (reply{200, fmt.Sprintf("{\"accepted\":true,\"delivered\":false,\"queued\":%q}\n", sameKey), "application/json"}) {
					t.Fatalf("prompt was not accepted as one keyed queue entry: %+v", r)
				}
			}
		})
	}
	compare(prompt, body, "owner", "short", 400, "invalid Idempotency-Key\n")
	compare(prompt, `{"text":"fixture","from":{}}`, "owner", "", 400, "invalid request\n")
	compare(prompt+"/images", `{"text":"fixture","images":[{"sha":"bad"}]}`, "owner", "", 400, "invalid image\n")
	compare(prompt, strings.Repeat(" ", 1<<20+1), "owner", "", 400, "invalid request\n")

	sha := strings.Repeat("c", 64)
	const imageKey = "fixture-prompt-images-002"
	compare(prompt+"/images", fmt.Sprintf(`{"images":[{"sha":%q,"name":"fixture.png","width":6,"height":7}]}`, sha), "cli", imageKey, 200,
		fmt.Sprintf("{\"accepted\":true,\"delivered\":false,\"queued\":%q}\n", imageKey))
	const resourceKey = "fixture-prompt-resource-003"
	compare(prompt, fmt.Sprintf(`{"resource_link":{"sha":%q,"name":"fixture.txt"}}`, sha), "owner", resourceKey, 200,
		fmt.Sprintf("{\"accepted\":true,\"delivered\":false,\"queued\":%q}\n", resourceKey))

	for _, l := range []*lane{goLane, rustLane} {
		if got := mustCall(l, "DELETE", conversation+"/queue/"+cancelQueueID, "", "owner", ""); got.status != 200 {
			t.Fatalf("could not drop fixture setup prompt: %+v", got)
		}
		if got := mustCall(l, "POST", conversation+"/cancel", "{}", "owner", "cancel-fixture-request"); got.status != 200 {
			t.Fatalf("could not release active fixture prompt: %+v", got)
		}
		next := func(key string) acp.PromptInput {
			t.Helper()
			select {
			case input := <-l.worker.delivered:
				if input.QueueID != key || input.From != nil || len(input.Mentions) != 0 {
					t.Fatalf("%s worker received wrong queue ID or forged metadata", l.name)
				}
				return input
			case <-time.After(4 * time.Second):
				t.Fatalf("%s worker did not run queued prompt %s", l.name, key)
				return acp.PromptInput{}
			}
		}
		if input := next(sameKey); input.Text != "fixture repeated" {
			t.Fatalf("%s text prompt changed: %+v", l.name, input)
		}
		if input := next(imageKey); len(input.Images) != 1 || input.Images[0].Sha != sha || input.Images[0].Name != "fixture.png" || input.Images[0].Width != 6 || input.Images[0].Height != 7 {
			t.Fatalf("%s image reference changed: %+v", l.name, input)
		}
		if input := next(resourceKey); input.ResourceLink == nil || input.ResourceLink.Sha != sha || input.ResourceLink.Name != "fixture.txt" {
			t.Fatalf("%s resource link changed: %+v", l.name, input)
		}
		var queued int
		for _, entry := range l.worker.log.Snapshot() {
			if entry.Kind == "queued_prompt" && strings.Contains(string(entry.Payload), sameKey) {
				queued++
			}
		}
		if queued != 1 {
			t.Fatalf("%s recorded %d copies of the retried prompt", l.name, queued)
		}
	}
	if recording {
		store := openCrewThreadStore(t, goHome)
		seed := goParitySeedRows(t, store.DB, "sessions", "id,node_id,transport,started_by,account_private,archived_at")
		observationsMu.Lock()
		defer observationsMu.Unlock()
		slices.SortFunc(race, func(a, b goParityHTTP) int { return strings.Compare(a.Request["Cookie"], b.Request["Cookie"]) })
		recordGoParity(t, "prompt.json", map[string]any{"sql": seed, "denials": denials, "public": public, "race": race, "health": health, "worker": worker})
	}

}
