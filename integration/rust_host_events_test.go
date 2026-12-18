package integration

import (
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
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
				frames <- frame
			}
		}
	}()
	return response, frames
}

// awaitFrame returns the first frame that matches, failing after the deadline.
func awaitFrame(t *testing.T, frames <-chan eventFrame, label string, match func(eventFrame) bool) eventFrame {
	t.Helper()
	deadline := time.After(6 * time.Second)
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
	fixture := filepath.Join(root, "replay.jsonl")
	if err := os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"live <reply>\"}}}\n"), 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_STATE_POLL", "50ms")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedWorkerCancellation(t, goHome)
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 5 * time.Second}
	send := func(record network.NodeRecord, method, path, body, cookie string) int {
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
		response.Body.Close()
		return response.StatusCode
	}
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		if status := send(record, "GET", "/api/events", "", ""); status != 401 {
			t.Fatalf("%s: unauthenticated events answered %d", record.Address, status)
		}
	}
	type lane struct {
		name   string
		record network.NodeRecord
		frames <-chan eventFrame
		member <-chan eventFrame
	}
	lanes := []*lane{{name: "Go", record: goRecord}, {name: "Rust", record: rustRecord}}
	for _, l := range lanes {
		response, frames := eventStream(t, l.record, "owner")
		if response.StatusCode != 200 || response.Header.Get("Content-Type") != "text/event-stream" || response.Header.Get("Cache-Control") != "no-store" {
			t.Fatalf("%s: stream headers %d %v", l.name, response.StatusCode, response.Header)
		}
		l.frames = frames
		_, l.member = eventStream(t, l.record, "member")
		// Each poller reports its first baseline once a stream watches.
		var topics []string
		for len(topics) < 3 {
			frame := awaitFrame(t, frames, l.name+" baseline", func(eventFrame) bool { return true })
			if frame.Node != "" || frame.Tables != nil {
				t.Fatalf("%s: baseline %+v", l.name, frame)
			}
			topics = append(topics, frame.Topic)
		}
		slices.Sort(topics)
		if strings.Join(topics, ",") != "projects,sessions,state" {
			t.Fatalf("%s: baseline topics %v", l.name, topics)
		}
	}
	// A replicated write names its tables; a sessions write also refreshes the sessions topic.
	for _, l := range lanes {
		if status := send(l.record, "PATCH", "/api/sessions/"+cancelFixtureID, "{\"name\":\"events\"}", "owner"); status != 200 {
			t.Fatalf("%s: rename answered %d", l.name, status)
		}
		// Background work (issues, mesh rows) may share the batch; streaming-only columns never show.
		awaitFrame(t, l.frames, l.name+" sessions state", func(f eventFrame) bool { return f.Topic == "state" && slices.Contains(f.Tables, "sessions") })
		awaitFrame(t, l.frames, l.name+" sessions topic", func(f eventFrame) bool { return f.Topic == "sessions" })
	}
	// ?session= follows one chat: its live worker, its stored log, or a fallback for other chats.
	const stored = "session-follow-stored"
	const live = "session-follow-live"
	for _, home := range []string{goHome, rustHome} {
		store := openCrewThreadStore(t, home)
		seedLiveChat(t, store.DB, stored)
		seedLiveChat(t, store.DB, live)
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
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
		startReplayWorker(t, home, live)
	}
	follow := func(record network.NodeRecord, query string, count int) []string {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), "GET", origin+"/api/events?"+query, nil)
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := (&http.Client{}).Do(request)
		if err != nil {
			t.Fatal(err)
		}
		defer response.Body.Close()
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
			return frames
		case <-time.After(6 * time.Second):
			t.Fatalf("%s %s: fewer than %d conversation frames", record.Address, query, count)
			return nil
		}
	}
	for _, c := range []struct {
		query string
		count int
	}{
		{"session=" + stored, 2},
		{"session=" + stored + "&since=1", 1},
		{"session=" + live, 1},
		{"session=session-cancel-archived", 1},
	} {
		want, got := follow(goRecord, c.query, c.count), follow(rustRecord, c.query, c.count)
		// Each worker stamps its own start time.
		stamp := regexp.MustCompile(`"ts":[0-9]+`)
		for i := range want {
			want[i] = stamp.ReplaceAllString(want[i], `"ts":0`)
		}
		for i := range got {
			got[i] = stamp.ReplaceAllString(got[i], `"ts":0`)
		}
		if !slices.Equal(want, got) {
			t.Fatalf("follow %s: Go %q, Rust %q", c.query, want, got)
		}
	}

	// Signing out ends that account's streams and leaves the others open.
	for _, l := range lanes {
		if status := send(l.record, "POST", "/api/logout", "", "member"); status != 200 && status != 204 {
			t.Fatalf("%s: logout answered %d", l.name, status)
		}
		awaitEnd(t, l.member, l.name+" member stream")
		if status := send(l.record, "PUT", "/api/agents/defaults", "{\"code_mode\":false}", "owner"); status != 200 {
			t.Fatalf("%s: defaults answered %d", l.name, status)
		}
		awaitFrame(t, l.frames, l.name+" defaults state", func(f eventFrame) bool { return f.Topic == "state" && slices.Contains(f.Tables, "agent_defaults") })
	}
}
