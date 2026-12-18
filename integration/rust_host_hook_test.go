//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/hooks"
)

func TestRustHookExecGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_CODE_MODE", "1")
	root := t.TempDir()
	type file struct {
		Text string      `json:"text"`
		Mode os.FileMode `json:"mode"`
	}
	files := map[string]file{}
	write := func(name string, data []byte, mode os.FileMode) string {
		t.Helper()
		path := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, data, mode); err != nil {
			t.Fatal(err)
		}
		files[name] = file{string(data), mode}
		return path
	}
	spec := func(name, event, matcher string, handler hooks.Handler) string {
		t.Helper()
		data, err := json.Marshal(hooks.ExecutionSpec{Event: hooks.Event(event), Matcher: matcher, Handler: handler, WorkingDir: root})
		if err != nil {
			t.Fatal(err)
		}
		return write(name, data, 0600)
	}
	t.Setenv("CODEX_PATH", write("fake-codex", []byte("#!/bin/sh\nprintf 'heading\\n{\"decision\":\"ask\",\"additional_context\":\"fixture\"}\\n'\n"), 0700))
	input := "{\"toolCall\":{\"name\":\"run_command\"}}"
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil || string(body) != input || r.Header.Get("Content-Type") != "application/json" || r.Header.Get("X-Test") != "fixture" {
			t.Errorf("unexpected hook request %s %s %v", r.Method, body, err)
		}
		w.WriteHeader(http.StatusBadRequest)
		_, _ = io.WriteString(w, "{\"permission\":\"ask\",\"updatedInput\":{\"ok\":true}}")
	}))
	t.Cleanup(server.Close)
	httpSpec := spec("http.json", "PreToolUse", "", hooks.Handler{Kind: hooks.HTTPHandler, URL: server.URL, Headers: map[string]string{"X-Test": "fixture"}})
	commandSpec := spec("command.json", "PreToolUse", "", hooks.Handler{Kind: hooks.CommandHandler, Command: "/bin/sh", Args: []string{"-c", "cat; printf %s \"$CURSOR_PLUGIN_ROOT\" >&2; printf %s \"$0\"; exit 7", "${CLAUDE_PLUGIN_ROOT}"}})
	promptSpec := spec("prompt.json", "SessionStart", "", hooks.Handler{Kind: hooks.PromptHandler, Prompt: "Describe the fixture", Model: "fixture"})
	agentSpec := spec("agent.json", "UserPromptSubmit", "", hooks.Handler{Kind: hooks.AgentHandler, Agent: "fixture", Prompt: "Describe the fixture"})
	spec("dispatch/a.json", "PreToolUse", "Bash", hooks.Handler{Kind: hooks.CommandHandler, Command: "printf '{\"decision\":\"ask\",\"additional_context\":\"first\"}'"})
	spec("dispatch/b.json", "PreToolUse", ".*", hooks.Handler{Kind: hooks.CommandHandler, Command: "printf '{\"updated_input\":{\"ok\":true}}'; printf denied >&2; exit 2"})
	spec("dispatch/c.json", "PreToolUse", "(", hooks.Handler{Kind: hooks.CommandHandler, Command: "printf '{\"message\":\"invalid matcher ran\"}'"})
	write("dispatch/bad.json", []byte("{"), 0600)
	guidance := write("guidance.md", []byte("Guide & fixtures\n"), 0600)

	type observation struct {
		Args   []string `json:"args"`
		Exit   int      `json:"exit"`
		Stdout string   `json:"stdout"`
		Stderr string   `json:"stderr"`
		JSON   bool     `json:"json"`
	}
	var observations []observation
	normalize := strings.NewReplacer(root, "$ROOT", server.URL, "$HOOK_URL")
	for _, tc := range []struct {
		name string
		json bool
		args []string
	}{
		{"command", false, []string{"command", "--target=claude", "--spec", commandSpec}},
		{"http", true, []string{"http", "--target=cursor", "--spec", httpSpec}},
		{"prompt", true, []string{"prompt", "--target=agy", "--spec", promptSpec}},
		{"agent", true, []string{"agent", "--target=opencode", "--spec", agentSpec}},
		{"guidance", true, []string{"inject-guidance", "--target=claude", "--event=session-start", "--file", guidance}},
		{"code-mode", true, []string{"code-mode", "--target=cursor"}},
		{"claude dispatch", true, []string{"dispatch", "--target=claude", "--event=pre-tool-use", "--specs-dir", filepath.Join(root, "dispatch")}},
		{"agy dispatch", true, []string{"dispatch", "--target=agy", "--event=preToolUse", "--specs-dir", filepath.Join(root, "dispatch")}},
		{"agy default", true, []string{"dispatch", "--target=agy", "--event=PreToolUse", "--specs-dir", filepath.Join(root, "missing")}},
		{"no match", true, []string{"dispatch", "--target=codex", "--event=Stop", "--specs-dir", filepath.Join(root, "dispatch")}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			args := append([]string{"hook-exec"}, tc.args...)
			var goOut, goErr, rustOut, rustErr bytes.Buffer
			runner := cli.NewRunner()
			runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(input), &goOut, &goErr
			wantCode, err := runner.Execute(t.Context(), args)
			if err != nil {
				t.Fatal(err)
			}
			command := exec.CommandContext(t.Context(), host, args...)
			command.Stdin, command.Stdout, command.Stderr = strings.NewReader(input), &rustOut, &rustErr
			gotCode := 0
			if err := command.Run(); err != nil {
				var exit *exec.ExitError
				if !errors.As(err, &exit) {
					t.Fatal(err)
				}
				gotCode = exit.ExitCode()
			}
			same := rustOut.String() == goOut.String()
			if tc.json {
				var got, want any
				same = json.Unmarshal(rustOut.Bytes(), &got) == nil && json.Unmarshal(goOut.Bytes(), &want) == nil && reflect.DeepEqual(got, want)
			}
			recordedArgs := make([]string, len(args))
			for i, arg := range args {
				recordedArgs[i] = normalize.Replace(arg)
			}
			observations = append(observations, observation{recordedArgs, wantCode, normalize.Replace(goOut.String()), normalize.Replace(goErr.String()), tc.json})
			if !same || gotCode != wantCode || rustErr.String() != goErr.String() {
				t.Errorf("Rust status %d, out %q, err %q\nGo   status %d, out %q, err %q", gotCode, rustOut.String(), rustErr.String(), wantCode, goOut.String(), goErr.String())
			}
		})
	}
	for name, data := range files {
		data.Text = normalize.Replace(data.Text)
		files[name] = data
	}
	recordGoParity(t, "hook.json", struct {
		Input    string          `json:"input"`
		Files    map[string]file `json:"files"`
		Commands []observation   `json:"commands"`
	}{input, files, observations})
}

func TestRustHookSessionStateGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	observed := make(chan map[string]string, 4)
	id, secret := "session-fixture", strings.Repeat("a", 64)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var state map[string]string
		if r.URL.Path != "/agent-state" || r.Method != "POST" || r.Header.Get("Authorization") != "Bearer "+secret || json.NewDecoder(r.Body).Decode(&state) != nil {
			t.Errorf("unexpected state request %s %s", r.Method, r.URL.Path)
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		observed <- state
		w.WriteHeader(http.StatusNoContent)
	}))
	t.Cleanup(server.Close)
	dir := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(map[string]string{"id": id, "address": strings.TrimPrefix(server.URL, "http://"), "secret": secret})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "worker.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	type observation struct {
		Command goParityCommand   `json:"command"`
		Report  map[string]string `json:"report"`
	}
	var observations []observation
	for _, tc := range []struct{ target, stdin, payload, want string }{
		{"claude", "{\"session_id\":\"from-hook\"}", "", "from-hook"},
		{"codex", "{}", "{\"type\":\"agent-turn-complete\",\"thread-id\":\"from-notify\"}", "from-notify"},
		{"codex", "{}", "{\"type\":\"other\"}", ""},
	} {
		args := []string{"hook-exec", "session-state", "--session", id, "--state", "idle", "--target", tc.target}
		if tc.payload != "" {
			args = append(args, tc.payload)
		}
		runner := cli.NewRunner()
		runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(tc.stdin), io.Discard, io.Discard
		code, err := runner.Execute(t.Context(), args)
		if err != nil || code != 0 {
			t.Fatalf("Go state hook status %d, %v", code, err)
		}
		item := observation{Command: goParityCommand{Args: args, Stdin: tc.stdin, ExitCode: code}}
		if tc.want == "" {
			if len(observed) != 0 {
				t.Fatal("Go reported state for an unrelated notification")
			}
		} else {
			if len(observed) != 1 {
				t.Fatalf("Go sent %d state reports, want 1", len(observed))
			}
			item.Report = <-observed
		}
		observations = append(observations, item)
		command := exec.CommandContext(t.Context(), host, args...)
		command.Stdin = strings.NewReader(tc.stdin)
		if output, err := command.CombinedOutput(); err != nil || len(output) != 0 {
			t.Fatalf("Rust state hook %q, %v", output, err)
		}
		if tc.want == "" {
			if len(observed) != 0 {
				t.Fatal("reported a state for an unrelated notification")
			}
			continue
		}
		if len(observed) != 1 {
			t.Fatalf("Rust sent %d state reports, want 1", len(observed))
		}
		want := map[string]string{"state": "idle", "agent_session_id": tc.want}
		if got := <-observed; !reflect.DeepEqual(got, want) || !reflect.DeepEqual(item.Report, want) {
			t.Fatalf("Rust report %v, Go %v, want %v", got, item.Report, want)
		}
	}
	recordGoParity(t, "worker.json", observations)
}
