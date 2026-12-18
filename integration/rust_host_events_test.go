package integration

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/tmaxmax/go-sse"
)

type eventFrame struct {
	Topic  string   `json:"topic"`
	Node   string   `json:"node"`
	Tables []string `json:"tables,omitempty"`
}

// eventStream reads one /api/events stream; the channel closes when the server ends it.
func eventStream(t *testing.T, record network.NodeRecord, cookie string) (*http.Response, <-chan eventFrame) {
	t.Helper()
	origin := "http://" + record.Address
	request, err := http.NewRequestWithContext(t.Context(), "GET", origin+"/api/events", nil)
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Origin", origin)
	request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
	response, err := (&http.Client{}).Do(request)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = response.Body.Close() })
	frames := make(chan eventFrame, 64)
	go func() {
		defer close(frames)
		for event, err := range sse.Read(response.Body, nil) {
			if err != nil {
				return
			}
			var frame eventFrame
			if json.Unmarshal([]byte(event.Data), &frame) == nil {
				select {
				case frames <- frame:
				case <-request.Context().Done():
					return
				}
			}
		}
	}()
	return response, frames
}

// awaitFrame returns the first frame that matches, failing after the deadline.
func awaitFrame(t *testing.T, frames <-chan eventFrame, label string, match func(eventFrame) bool) eventFrame {
	t.Helper()
	return awaitFrameBefore(t, frames, label, 6*time.Second, match)
}

func awaitFrameBefore(t *testing.T, frames <-chan eventFrame, label string, timeout time.Duration, match func(eventFrame) bool) eventFrame {
	t.Helper()
	deadline := time.After(timeout)
	for {
		select {
		case frame, ok := <-frames:
			if !ok {
				t.Fatalf("%s: stream ended", label)
			}
			if match(frame) {
				return frame
			}
		case <-deadline:
			t.Fatalf("%s: no matching event", label)
		}
	}
}

func awaitEnd(t *testing.T, frames <-chan eventFrame, label string) {
	t.Helper()
	deadline := time.After(6 * time.Second)
	for {
		select {
		case _, ok := <-frames:
			if !ok {
				return
			}
		case <-deadline:
			t.Fatalf("%s: stream stayed open", label)
		}
	}
}

func TestRustEventsGoParity(t *testing.T) {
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
	t.Setenv("AGENTPACK_TEST_STATE_POLL", "10ms")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	const node = "fixture-event-node"
	seedLifecycleState(t, goHome, node)
	const stored = "session-follow-stored"
	const live = "session-follow-live"
	const archived = "session-follow-archived"
	recording := goParityFixtureDir(t) != ""
	var seed []string
	{

		store := openCrewThreadStore(t, goHome)
		for _, id := range []string{cancelFixtureID, stored, live, archived} {
			seedLiveChat(t, store.DB, id)
		}
		if _, err := store.DB.Exec("UPDATE sessions SET archived_at=1 WHERE id=?", archived); err != nil {
			t.Fatal(err)
		}
		if _, err := store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES(?,'sharing','{\"enabled\":false}')", node); err != nil {
			t.Fatal(err)
		}
		for seq, body := range []string{
			`{"seq":1,"ts":5,"kind":"prompt","payload":{"text":{"text":"stored <one>"}}}`,
			`{ "kind": "agent_message_chunk", "seq": 2, "ts": 6, "payload": { "text": {"text":"two"} } }`,
		} {
			if _, err := store.DB.Exec("INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)", stored, seq+1, body); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := store.DB.Exec("UPDATE sessions SET last_seq=2 WHERE id=?", stored); err != nil {
			t.Fatal(err)
		}
		if recording {
			seed = append(seed, goParitySeedRows(t, store.DB, "sessions", "id,node_id,harness,transport,started_by,archived_at,last_seq")...)
			seed = append(seed, goParitySeedRows(t, store.DB, "node_settings", "node_id,key,value")...)
			seed = append(seed, goParitySeedRows(t, store.DB, "conversation_events", "session_id,seq,body")...)
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	var changes []goParityHTTP
	client := &http.Client{Timeout: 5 * time.Second}
	send := func(t *testing.T, record network.NodeRecord, method, path, body, cookie string) int {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
		response, err := client.Do(request)
		if err != nil {
			t.Fatal(err)
		}
		if recording && record.Address == goRecord.Address {
			data, err := io.ReadAll(response.Body)
			if err != nil {
				t.Fatal(err)
			}
			changes = append(changes, goParityHTTP{Method: method, Path: path, Input: body, Status: response.StatusCode,
				Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=" + cookie},
				Headers: []string{response.Header.Get("Content-Type")}, Body: []string{string(data)}})
		}
		response.Body.Close()
		return response.StatusCode
	}

	follow := func(t *testing.T, record network.NodeRecord, path string, count int) []string {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), "GET", origin+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.Close = strings.HasPrefix(path, "/api/sessions/")
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := (&http.Client{}).Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
		if response.StatusCode != 200 || response.Header.Get("Content-Type") != "text/event-stream" {
			t.Fatalf("%s %s: expected SSE, got %d %v", record.Address, path, response.StatusCode, response.Header)
		}
		got := make(chan []string, 1)
		go func() {
			var frames []string
			for event, err := range sse.Read(response.Body, nil) {
				if err != nil {
					break
				}
				if event.Type != "" {
					frames = append(frames, event.Type+" "+event.LastEventID+" "+event.Data)
					if len(frames) == count {
						break
					}
				}
			}
			got <- frames
		}()
		select {
		case frames := <-got:
			if len(frames) != count {
				t.Fatalf("%s %s: expected %d conversation frames, got %q", record.Address, path, count, frames)
			}
			return frames
		case <-time.After(6 * time.Second):
			t.Fatalf("%s %s: fewer than %d conversation frames", record.Address, path, count)
			return nil
		}
	}
	cases := []struct {
		path   string
		count  int
		worker bool
	}{
		{"/api/events?session=" + stored, 2, false},
		{"/api/events?session=" + stored + "&since=1", 1, false},
		{"/api/events?session=" + live, 1, true},
		{"/api/events?session=" + archived, 1, false},
		{"/api/sessions/" + live + "/conversation?stream=1", 1, true},
	}
	var results [2][][]string
	var streamHeaders []string
	var baseline []eventFrame
	var observed []eventFrame

	t.Run("gateways", func(t *testing.T) {
		for i, lane := range []struct {
			name, home string
			record     network.NodeRecord
		}{{"Go", goHome, goRecord}, {"Rust", rustHome, rustRecord}} {
			t.Run(lane.name, func(t *testing.T) {
				t.Parallel()
				if status := send(t, lane.record, "GET", "/api/events", "", ""); status != 401 {
					t.Fatalf("unauthenticated events answered %d", status)
				}
				response, frames := eventStream(t, lane.record, "owner")
				if response.StatusCode != 200 || response.Header.Get("Content-Type") != "text/event-stream" || response.Header.Get("Cache-Control") != "no-store" {
					t.Fatalf("stream headers %d %v", response.StatusCode, response.Header)
				}
				if recording && i == 0 {
					streamHeaders = []string{response.Header.Get("Content-Type"), response.Header.Get("Cache-Control")}
				}
				_, member := eventStream(t, lane.record, "member")
				// Startup issues and the Go mesh can emit frames between the baseline topics.
				topics := map[string]bool{"projects": true, "sessions": true, "state": true}
				for len(topics) > 0 {
					frame := awaitFrame(t, frames, "baseline", func(f eventFrame) bool {
						return f.Tables == nil && topics[f.Topic]
					})
					if frame.Node != "" {
						t.Fatalf("baseline %+v", frame)
					}
					if recording && i == 0 {
						baseline = append(baseline, frame)
					}
					delete(topics, frame.Topic)
				}

				if status := send(t, lane.record, "PATCH", "/api/sessions/"+cancelFixtureID, "{\"name\":\"events\"}", "owner"); status != 200 {
					t.Fatalf("rename answered %d", status)
				}
				updated := awaitFrame(t, frames, "sessions state", func(f eventFrame) bool { return f.Topic == "state" && slices.Contains(f.Tables, "sessions") })
				sessions := awaitFrame(t, frames, "sessions topic", func(f eventFrame) bool { return f.Topic == "sessions" })
				if recording && i == 0 {
					updated.Tables = []string{"sessions"}
					observed = append(observed, updated, sessions)
				}

				// The same gateway follows the live worker and replies from stored history.
				disconnected := streamFixtureWorker(t, lane.home, live)
				awaitWorkerDisconnect := func(t *testing.T) {
					t.Helper()
					select {
					case <-disconnected:
					case <-time.After(2 * time.Second):
						t.Fatal("closing browser events did not disconnect the idle worker stream")
					}
				}
				results[i] = make([][]string, len(cases))
				t.Run("follow", func(t *testing.T) {
					for j, c := range cases {
						t.Run(c.path, func(t *testing.T) {
							t.Parallel()
							results[i][j] = follow(t, lane.record, c.path, c.count)
							if c.worker {
								awaitWorkerDisconnect(t)
							}
						})
					}
				})

				// Signing out ends the member's stream and leaves the owner's stream open.
				if status := send(t, lane.record, "POST", "/api/logout", "", "member"); status != 200 && status != 204 {
					t.Fatalf("logout answered %d", status)
				}
				awaitEnd(t, member, "member stream")
				if status := send(t, lane.record, "PUT", "/api/agents/defaults", "{\"code_mode\":false}", "owner"); status != 200 {
					t.Fatalf("defaults answered %d", status)
				}
				defaults := awaitFrame(t, frames, "defaults state", func(f eventFrame) bool { return f.Topic == "state" && slices.Contains(f.Tables, "agent_defaults") })
				if recording && i == 0 {
					defaults.Tables = []string{"agent_defaults"}
					observed = append(observed, defaults)
				}
			})
		}
	})
	if t.Failed() || results[0] == nil || results[1] == nil {
		return
	}
	for i, c := range cases {
		if want, got := results[0][i], results[1][i]; !slices.Equal(want, got) {
			t.Fatalf("follow %s: Go %q, Rust %q", c.path, want, got)
		}
	}
	if recording {
		type followCase struct {
			Path   string   `json:"path"`
			Worker bool     `json:"worker"`
			Frames []string `json:"frames"`
		}
		follows := make([]followCase, len(cases))
		for i, c := range cases {
			follows[i] = followCase{c.path, c.worker, results[0][i]}
		}
		slices.SortFunc(baseline, func(a, b eventFrame) int { return strings.Compare(a.Topic, b.Topic) })
		recordGoParity(t, "events.json", map[string]any{"sql": seed, "node": node, "headers": streamHeaders, "baseline": baseline, "observed": observed, "changes": changes, "follows": follows})
	}
}

func TestRustLibraryEventsGoParity(t *testing.T) {
	root, goHome, rustHome, host, db := projectParityHomes(t)
	library, err := registry.New(goHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = library.Close() })
	goURL, rustURL := startProjectParity(t, root, goHome, rustHome, host, db, gateway.GatewayOptions{
		Library: projectartifacts.LibraryOptions{Store: library},
	})
	rustLibrary, err := registry.New(rustHome)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = rustLibrary.Close() })
	var observations map[string]any
	if goParityFixtureDir(t) != "" {
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "library-events.json", observations)
			}
		})
	}
	libraryFrame := func(f eventFrame) bool { return f.Topic == "library" && f.Node == "" && f.Tables == nil }
	for _, lane := range []struct {
		name, origin string
		store        *registry.Store
	}{{"Go", goURL, library}, {"Rust", rustURL, rustLibrary}} {
		t.Run(lane.name, func(t *testing.T) {
			t.Parallel()
			record := network.NodeRecord{Address: strings.TrimPrefix(lane.origin, "http://")}
			response, frames := eventStream(t, record, "owner")
			if response.StatusCode != 200 {
				t.Fatalf("events status %d", response.StatusCode)
			}
			initial := awaitFrame(t, frames, "initial library topic", libraryFrame)
			if err := lane.store.ImportPackages([]registry.Package{{Module: "github.com/fixture/events", Commit: "123", Kind: "skill", CacheKey: "fixture-events"}}); err != nil {
				t.Fatal(err)
			}
			changed := awaitFrameBefore(t, frames, "library change", 15*time.Second, libraryFrame)
			if lane.name == "Go" && goParityFixtureDir(t) != "" {
				store := openCrewThreadStore(t, goHome)
				seed := goParitySeedRows(t, store.DB, "registry_objects", "digest,body")
				if len(seed) != 1 {
					t.Fatalf("expected one fixture Library object, got %d", len(seed))
				}
				observations = map[string]any{"baseline": initial, "changed": changed, "sql": seed}
			}
		})
	}
}

func streamFixtureWorker(t *testing.T, home, id string) <-chan struct{} {
	t.Helper()
	secret := network.RandomToken()
	disconnected := make(chan struct{}, 2)
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/conversation" || r.URL.Query().Get("stream") != "1" || r.Header.Get("Authorization") != "Bearer "+secret || r.Header.Get("Cookie") != "" {
			t.Error("unexpected fixture worker stream request")
			http.Error(w, "unexpected fixture request", http.StatusBadRequest)
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = io.WriteString(w, "id: 1\nevent: conversation\ndata: {\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"live <reply>\"}}}\n\n")
		if err := http.NewResponseController(w).Flush(); err != nil {
			t.Error(err)
			return
		}
		<-r.Context().Done()
		select {
		case disconnected <- struct{}{}:
		default:
		}
	}))
	t.Cleanup(func() {
		defer worker.Close()
		if !t.Failed() {
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			defer cancel()
			if err := worker.Config.Shutdown(ctx); err != nil {
				t.Errorf("worker did not drain after both streams closed: %v", err)
			}
		}
		worker.CloseClientConnections()
	})
	putFixtureWorker(t, home, id, network.WorkerRecord{ID: id, Address: worker.Listener.Addr().String(), Secret: secret})
	return disconnected
}
