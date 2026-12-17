package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustLogsGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	binary := installBrowserParity(t, root, host, library)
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
	at := time.Now().UTC().Truncate(time.Microsecond).Add(-3 * time.Minute)
	trace := obs.NewTrace().ID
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
	run := func(home string, rust bool, args ...string) any {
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
	compare := func(home string, args ...string) {
		t.Helper()
		want := run(goHome, false, args...)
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
	compare(goHome, "issues")
	compare(goHome, "show", fp)
	compare(goHome, "trace", trace)
	startRustBrowser(t, binary, rustHome)
	compare(rustHome, "issues", "--status=")
	compare(rustHome, "show", fp)
	compare(rustHome, "trace", trace, "--all-nodes")
	compare(rustHome, "query", "--node", "source", "--level", "error", "--kind", "ui.error", "--trace", trace, "--session", "session-1", "--limit", "2", "--grep", "fixTURE", "--since", "1h30m")
	for _, step := range []struct {
		args   []string
		status string
	}{{[]string{"resolve", fp, "--version", "v2.0.0", "--note", "fixed"}, "resolved"}, {[]string{"ignore", fp}, "ignored"}, {[]string{"reopen", fp}, "open"}} {
		run(rustHome, true, step.args...)
		if got := run(rustHome, false, "show", fp).(map[string]any)["status"]; got != step.status {
			t.Fatalf("status %v", got)
		}
	}
	dest := filepath.Join(root, "bundle")
	run(rustHome, true, "bundle", fp, "-o", dest)
	for _, name := range []string{"issue.json", "versions.json", "rows.json", "traces.ndjson"} {
		data, err := os.ReadFile(filepath.Join(dest, name))
		if err != nil || len(data) == 0 || bytes.Contains(data, []byte("opaque")) || bytes.Contains(data, []byte("/path/name")) {
			t.Fatalf("invalid %s %v", name, err)
		}
	}
}
