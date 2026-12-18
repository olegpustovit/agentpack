package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

func logsSetup(t *testing.T) (string, string, string) {
	t.Helper()
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	return host, library, root
}

func logsRunner(t *testing.T, binary string) func(string, bool, ...string) any {
	t.Helper()
	return func(home string, rust bool, args ...string) any {
		t.Helper()
		args = append([]string{"logs", "--json"}, args...)
		t.Setenv("AGENTPACK_HOME", home)
		var out bytes.Buffer
		if rust {
			cmd := exec.CommandContext(t.Context(), binary, args...)
			cmd.Stdout = &out
			cmd.Stderr = os.Stderr
			if err := cmd.Run(); err != nil {
				t.Fatalf("Rust %v: %v", args, err)
			}
		} else {
			runner := cli.Runner{Stdin: strings.NewReader(""), Stdout: &out, Stderr: io.Discard}
			if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
				t.Fatalf("Go %v: %d %v", args, code, err)
			}
		}
		var value any
		if err := json.Unmarshal(out.Bytes(), &value); err != nil {
			t.Fatal(err)
		}
		return value
	}
}

func seedLogs(t *testing.T, root string) (string, string, string, string, time.Time) {
	t.Helper()

	var fixture struct{ Input, Want map[string]any }
	data, err := os.ReadFile("../internal/obs/testdata/redaction.json")
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(data, &fixture); err != nil {
		t.Fatal(err)
	}
	got, _ := json.Marshal(obs.Redact(fixture.Input))
	want, _ := json.Marshal(fixture.Want)
	if !bytes.Equal(got, want) {
		t.Fatalf("Go redaction %s want %s", got, want)
	}
	at := time.Now().UTC().Truncate(time.Second).Add(-3 * time.Minute)
	const trace = "0123456789abcdef0123456789abcdef"
	var events []obs.Event
	for i := range 23 {
		e := obs.Event{TS: at.Add(time.Duration(i) * time.Microsecond), TraceID: trace, SpanID: fmt.Sprintf("%016x", i+1), NodeID: "source", Proc: "gateway", Kind: "ui.error", Name: "Fixture", SessionID: "session-1", Level: "error", Stack: "assets/a.js", Attrs: map[string]any{"error_name": "Fixture", "message": "failed /path/name request-1 123", "route": "/sessions", "version": "v1.2.0", "payload": fixture.Input}}
		if i == 0 {
			e.Kind = "http"
			e.Level = "info"
		}
		events = append(events, e)
	}
	fp := obs.Fingerprint(events[1])
	goHome := filepath.Join(root, "go")
	rustHome := filepath.Join(root, "rust")
	for _, home := range []string{goHome, rustHome} {
		db, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		if err = db.BindNode(t.Context(), "source"); err != nil {
			t.Fatal(err)
		}
		if home == goHome {
			logs, err := obs.Open(home, obs.StoreOptions{Metadata: obs.Metadata{NodeID: "source"}, State: &obs.IssueState{Reader: db.Reader, Writer: db.DB, Transaction: db.WriteTransaction}})
			if err != nil {
				t.Fatal(err)
			}
			if err = logs.Import(t.Context(), events); err != nil {
				t.Fatal(err)
			}
			if err = logs.Close(); err != nil {
				t.Fatal(err)
			}
		} else {
			path := filepath.Join(home, "logs", "spool")
			if err = os.MkdirAll(path, 0700); err != nil {
				t.Fatal(err)
			}
			file, err := os.Create(filepath.Join(path, "fixture-1.ndjson"))
			if err != nil {
				t.Fatal(err)
			}
			for _, e := range events {
				if err = json.NewEncoder(file).Encode(e); err != nil {
					t.Fatal(err)
				}
			}
			if err = file.Close(); err != nil {
				t.Fatal(err)
			}
		}
		if err = db.Close(); err != nil {
			t.Fatal(err)
		}
	}
	if t.Name() == "TestRustLogsGoParity" && goParityFixtureDir(t) != "" {
		for i := range events {
			events[i].TS = time.UnixMicro(int64(i)).UTC()
			delete(events[i].Attrs, "payload") // replay reads the shared redaction input
		}
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "events.json", events)
			}
		})
	}
	return goHome, rustHome, fp, trace, at
}

func TestRustLogsGoParity(t *testing.T) {
	host, library, root := logsSetup(t)
	binary := installBrowserParity(t, root, host, library)
	goHome, rustHome, fp, trace, at := seedLogs(t, root)
	run := logsRunner(t, binary)
	type observation struct {
		Args  []string        `json:"args"`
		Value json.RawMessage `json:"value"`
	}
	var observations []observation
	compare := func(home string, args ...string) {
		t.Helper()
		want := run(goHome, false, args...)
		if home == rustHome && goParityFixtureDir(t) != "" {
			value := recordLogTimes(t, at, want)
			observations = append(observations, observation{append([]string{"logs", "--json"}, args...), value})
		}
		for _, rust := range []bool{false, true} {
			got := run(home, rust, args...)
			if !reflect.DeepEqual(got, want) {
				a, _ := json.Marshal(got)
				b, _ := json.Marshal(want)
				n := 0
				for n < min(len(a), len(b)) && a[n] == b[n] {
					n++
				}
				t.Fatalf("%v rust=%v byte %d got %.180s want %.180s", args, rust, n, a[max(0, n-40):], b[max(0, n-40):])
			}
		}
	}
	compare(goHome, "show", fp)
	startRustBrowser(t, binary, rustHome)
	for _, home := range []string{goHome, rustHome} {
		db, err := state.OpenReadOnly(home)
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		for _, table := range []string{"issue_counts", "issue_log_cursors"} {
			var n int
			if err := db.QueryRow("SELECT sum(count) FROM "+table+" WHERE fingerprint=? AND node_id='source'", fp).Scan(&n); err != nil || n != 22 {
				t.Fatalf("%s %s count=%d err=%v", home, table, n, err)
			}
		}
	}
	compare(rustHome, "issues", "--status=")
	compare(rustHome, "show", fp)
	compare(rustHome, "trace", trace, "--all-nodes")
	compare(rustHome, "query", "--node", "source", "--level", "error", "--kind", "ui.error", "--trace", trace, "--session", "session-1", "--limit", "2", "--grep", "fixTURE", "--since", "1h30m")
	recordGoParity(t, "commands.json", observations)
}

func recordLogTimes(t *testing.T, at time.Time, value any) json.RawMessage {
	t.Helper()
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	for i := range 23 {
		ts := at.Add(time.Duration(i) * time.Microsecond).Format(time.RFC3339Nano)
		data = bytes.ReplaceAll(data, fmt.Appendf(nil, "%q", ts), fmt.Appendf(nil, `"AT+%d"`, i))
	}
	return data
}

func TestRustLogsChangeGoParity(t *testing.T) {
	t.Setenv("USER", "parity-operator")
	t.Setenv("USERNAME", "parity-operator")
	host, library, root := logsSetup(t)
	binary := installBrowserParity(t, root, host, library)
	home, _, fp, _, at := seedLogs(t, root)
	run := logsRunner(t, binary)
	type mutation struct {
		Args   []string `json:"args"`
		Status string   `json:"status"`
	}
	var mutations []mutation
	for _, step := range []mutation{{[]string{"resolve", fp, "--version", "v2.0.0", "--note", "fixed"}, "resolved"}, {[]string{"ignore", fp}, "ignored"}, {[]string{"reopen", fp}, "open"}} {
		run(home, true, step.Args...)
		got, _ := run(home, false, "show", fp).(map[string]any)["status"].(string)
		if got != step.Status {
			t.Fatalf("status %v", got)
		}
		mutations = append(mutations, mutation{append([]string{"logs", "--json"}, step.Args...), got})
	}
	dest, reference := filepath.Join(root, "bundle"), filepath.Join(root, "go-bundle")
	run(home, false, "bundle", fp, "--output", reference)
	run(home, true, "bundle", fp, "-o", dest)
	files := make(map[string][]json.RawMessage)
	for _, name := range []string{"issue.json", "versions.json", "rows.json", "traces.ndjson"} {
		data, err := os.ReadFile(filepath.Join(dest, name))
		if err != nil || len(data) == 0 || bytes.Contains(data, []byte("opaque")) || bytes.Contains(data, []byte("/path/name")) {
			t.Fatalf("invalid %s %v", name, err)
		}
		expected, err := os.ReadFile(filepath.Join(reference, name))
		if err != nil {
			t.Fatal(err)
		}
		goFile, rustFile := json.NewDecoder(bytes.NewReader(expected)), json.NewDecoder(bytes.NewReader(data))
		for {
			var got, want any
			goErr, rustErr := goFile.Decode(&want), rustFile.Decode(&got)
			if goErr == io.EOF && rustErr == io.EOF {
				break
			}
			if goErr != nil || rustErr != nil || !reflect.DeepEqual(got, want) {
				t.Fatalf("%s mismatch got %v (%v), want %v (%v)", name, got, rustErr, want, goErr)
			}
			if goParityFixtureDir(t) != "" {
				if obj, ok := want.(map[string]any); ok && obj["resolved_at"] != nil {
					obj["resolved_at"] = "$RESOLVED_AT"
				}
				files[name] = append(files[name], recordLogTimes(t, at, want))
			}
		}
	}
	recordGoParity(t, "changes.json", map[string]any{"fingerprint": fp, "mutations": mutations, "bundle": files})
}

func TestRustLogsUsageGoParity(t *testing.T) {
	host, library, root := logsSetup(t)
	binary := installBrowserParity(t, root, host, library)
	run := logsRunner(t, binary)
	home := t.TempDir()
	secret := strings.Repeat("a", 64)
	requests := make(chan string, 10)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+secret {
			t.Error("missing gateway authorization")
			w.WriteHeader(403)
			return
		}
		requests <- r.URL.RequestURI()
		if r.URL.Path == "/api/nodes" {
			io.WriteString(w, `[{"id":"other","online":true},{"id":"offline","online":false}]`)
			return
		}
		if r.URL.Path != "/api/ui-usage" || r.URL.Query().Get("days") != "10" {
			t.Errorf("unexpected request %s", r.URL)
		}
		view := "view.home"
		if node := r.URL.Query().Get("node"); node != "" {
			if node != "other" {
				t.Errorf("node %s", node)
			}
			view = "view.peer"
		}
		fmt.Fprintf(w, `{"days":10,"rows":[{"id":"save","uses":2,"days":1}],"viewed":[%q]}`, view)
	}))
	defer server.Close()
	dir := filepath.Join(home, "network")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	lock := flock.New(filepath.Join(dir, "gateway.lock"))
	if err := lock.Lock(); err != nil {
		t.Fatal(err)
	}
	defer lock.Close()
	record, _ := json.Marshal(map[string]string{"address": strings.TrimPrefix(server.URL, "http://"), "secret": secret})
	if err := os.WriteFile(filepath.Join(dir, "node.json"), record, 0600); err != nil {
		t.Fatal(err)
	}
	args := []string{"ui-usage", "--days", "10", "--all-nodes"}
	want := run(home, false, args...)
	var goRequests []string
	for len(requests) > 0 {
		goRequests = append(goRequests, <-requests)
	}
	slices.Sort(goRequests)
	got := run(home, true, args...)
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v want %v", got, want)
	}
	recordGoParity(t, "usage.json", struct {
		Args     []string `json:"args"`
		Value    any      `json:"value"`
		Requests []string `json:"requests"`
	}{append([]string{"logs", "--json"}, args...), want, goRequests})
}

func TestRustLogsProfileGoParity(t *testing.T) {
	host, library, root := logsSetup(t)
	binary := installBrowserParity(t, root, host, library)
	home := t.TempDir()
	seedLifecycleState(t, home, "profile")
	node, _, done := startManagedRust(t, binary, home)
	paths := []string{"/api/debug/timings", "/api/debug/pprof/profile"}
	for _, path := range paths {
		data, err := gateway.NodeRequest(t.Context(), home, "GET", path)
		if err != nil || !json.Valid(data) {
			t.Fatalf("%s %s %v", path, data, err)
		}
		if strings.Contains(path, "pprof") && !bytes.Contains(data, []byte("GET /api/debug/timings")) {
			t.Fatalf("missing route profile %s", data)
		}
	}
	trace := obs.NewTrace()
	base := "http://" + node.Address
	req, err := http.NewRequestWithContext(t.Context(), "POST", base+"/api/node/stop", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Origin", base)
	req.Header.Set("traceparent", trace.TraceParent())
	req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	body, err := io.ReadAll(res.Body)
	res.Body.Close()
	if err != nil || res.StatusCode != 200 || res.Header.Get("X-Agentpack-Trace") != trace.ID {
		t.Fatalf("stop %d trace %q: %v", res.StatusCode, res.Header.Get("X-Agentpack-Trace"), err)
	}
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("gateway did not stop")
	}
	events, err := obs.TraceEvents(t.Context(), home, trace.ID)
	if err != nil || len(events) != 1 || events[0].Name != "POST /api/node/stop" || events[0].Status != 200 || events[0].Attrs["response_bytes"] != float64(len(body)) {
		t.Fatalf("shutdown trace %v: %v", events, err)
	}
	recordGoParity(t, "profile.json", map[string]any{
		"paths":     paths,
		"stop_body": json.RawMessage(body),
		"trace": map[string]any{
			"name":           events[0].Name,
			"kind":           events[0].Kind,
			"status":         events[0].Status,
			"node_id":        events[0].NodeID,
			"response_bytes": events[0].Attrs["response_bytes"],
		},
	})
}

func TestRustLogsRoutesGoParity(t *testing.T) {
	host, library, root := logsSetup(t)
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome, fp, trace, at := seedLogs(t, root)
	for _, home := range []string{goHome, rustHome} {
		seedLifecycleState(t, home, "source")
	}
	goURL, rustURL := startBrowserParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 2 * time.Second}
	t.Cleanup(client.CloseIdleConnections)
	call := func(base, method, path, body string, status int) any {
		t.Helper()
		req, err := http.NewRequestWithContext(t.Context(), method, base+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Origin", base)
		parent := obs.NewTrace()
		req.Header.Set("traceparent", parent.TraceParent())
		req.Header.Set("Content-Type", "application/json")
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		if ids := res.Header.Values("X-Agentpack-Trace"); len(ids) != 1 || ids[0] != parent.ID {
			t.Errorf("%s %s trace header %v want %s", base, path, ids, parent.ID)
		}
		data, err := io.ReadAll(res.Body)
		if err != nil || res.StatusCode != status {
			t.Errorf("%s %s %d expected %d: %.200s %v", base, path, res.StatusCode, status, data, err)
		}
		var value any
		if json.Unmarshal(data, &value) != nil {
			return string(data)
		}
		// Go can record its offline Tailscale startup as a separate issue.
		if path == "/api/logs/issues" {
			for _, item := range value.([]any) {
				if item.(map[string]any)["fingerprint"] == fp {
					return item
				}
			}
			t.Fatalf("%s missing fixture issue", base)
		}
		if item, ok := value.(map[string]any); ok {
			delete(item, "resolved_at")
		}
		return value
	}
	type observation struct {
		Method string          `json:"method"`
		Path   string          `json:"path"`
		Input  string          `json:"input,omitempty"`
		Status int             `json:"status"`
		Value  json.RawMessage `json:"value"`
	}
	var observations []observation
	var cursor string
	record := goParityFixtureDir(t) != ""
	compare := func(method, path, body string, status int) any {
		t.Helper()
		want, got := call(goURL, method, path, body, status), call(rustURL, method, path, body, status)
		if !reflect.DeepEqual(got, want) {
			a, _ := json.Marshal(got)
			b, _ := json.Marshal(want)
			n := 0
			for n < min(len(a), len(b)) && a[n] == b[n] {
				n++
			}
			t.Errorf("%s %s byte %d got %.180s want %.180s", method, path, n, a[max(0, n-40):], b[max(0, n-40):])
		}
		if record {
			value := recordLogTimes(t, at, want)
			if page, ok := want.(map[string]any); ok {
				if next, ok := page["next_cursor"].(string); ok && next != "" {
					cursor = next
					value = bytes.ReplaceAll(value, fmt.Appendf(nil, "%q", cursor), []byte(`"$CURSOR"`))
				}
			}
			if cursor != "" {
				path = strings.ReplaceAll(path, cursor, "$CURSOR")
			}
			observations = append(observations, observation{method, path, body, status, value})
		}
		return want
	}
	issue := "/api/logs/issues/" + fp
	compare("GET", "/api/logs/issues", "", 200)
	compare("GET", issue, "", 200)
	traces := "/api/logs/traces/" + trace
	page := compare("GET", traces+"?page=1", "", 200).(map[string]any)
	compare("GET", traces+"?page=1&after="+page["next_cursor"].(string), "", 200)
	compare("GET", traces, "", 200)
	compare("POST", issue+"/resolve", `{"version":"v2.0.0","note":"fixed"}`, 200)
	compare("POST", issue+"/ignore", "", 200)
	compare("POST", issue+"/reopen", "", 200)
	compare("GET", "/api/logs/trace/"+trace, "", 403)
	compare("POST", "/api/logs/ingest", "{}", 403)
	compare("POST", "/api/telemetry", "{}", 400)
	compare("POST", "/api/telemetry", `{"uses":[{"id":"save","route":"/settings","device":"desktop","n":2},{"id":"view.home","route":"/","device":"phone","n":1}],"events":[{"name":"Test","message":"error"}]}`, 204)
	compare("GET", "/api/ui-usage?days=14", "", 200)
	compare("GET", "/api/ui-usage?days=0", "", 400)
	compare("POST", "/api/debug/timings", `{"name":"chat-first-frame","duration_ms":12.5}`, 204)
	compare("GET", "/api/debug/timings", "", 403)
	compare("GET", "/api/debug/pprof/profile", "", 403)
	recordGoParity(t, "routes.json", map[string]any{"fingerprint": fp, "steps": observations})
}
