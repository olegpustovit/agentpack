package network

import (
	"bytes"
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
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
	"github.com/olegpustovit/agentpack/internal/hooks"
)

type shellFixture struct {
	url    string
	dir    string
	log    *acp.EventLog
	broker *acp.Broker
	client *acp.HarnessClient
	shell  *chatShell
}

func newShellFixture(t *testing.T) *shellFixture {
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("this fixture uses Unix shell commands")
	}
	dir := t.TempDir()
	log := acp.NewEventLog(0)
	broker := acp.NewBroker(nil, nil, nil, nil)
	client := acp.NewHarnessClient(dir, log, broker)
	shell := &chatShell{client: client, env: append(os.Environ(), "AGENT_ONLY=agent-env"), dir: dir, life: t.Context(), staged: commandHooks{session: "chat-1"}}
	conv := NewConversationSession(log, broker)
	conv.setShell(shell)
	worker, err := WorkerHandler(t.Context(), nil, conv, strings.Repeat("s", 64), t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(worker)
	t.Cleanup(func() { server.Close(); _ = client.Terminals.Close() })
	return &shellFixture{url: server.URL, dir: dir, log: log, broker: broker, client: client, shell: shell}
}

func (f *shellFixture) post(ctx context.Context, path string, body any) (*http.Response, error) {
	data, _ := json.Marshal(body)
	request, _ := http.NewRequestWithContext(ctx, http.MethodPost, f.url+path, bytes.NewReader(data))
	request.Header.Set("Authorization", "Bearer "+strings.Repeat("s", 64))
	return http.DefaultClient.Do(request)
}

// exec runs one command and returns its status, result and error text.
func (f *shellFixture) exec(t *testing.T, req ExecRequest) (int, ExecResult, string) {
	response, err := f.post(t.Context(), "/exec", req)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	body, _ := io.ReadAll(response.Body)
	var result ExecResult
	if response.StatusCode == http.StatusOK {
		if err := json.Unmarshal(body, &result); err != nil {
			t.Fatal(err)
		}
	}
	return response.StatusCode, result, strings.TrimSpace(string(body))
}

// answer answers every permission the chat is asked with option.
func (f *shellFixture) answer(t *testing.T, option string) {
	ctx, cancel := context.WithCancel(t.Context())
	t.Cleanup(cancel)
	go func() {
		var seen int64
		for {
			changed := f.log.Changed()
			entries, _, _ := f.log.ReadSince(seen)
			for _, entry := range entries {
				seen = entry.Seq
				var request struct {
					RequestID string `json:"requestId"`
				}
				if entry.Kind == "permission_request" && json.Unmarshal(entry.Payload, &request) == nil {
					f.broker.Answer(request.RequestID, option)
				}
			}
			select {
			case <-changed:
			case <-ctx.Done():
				return
			}
		}
	}()
}

// entries are the log's entries of kind, as maps.
func (f *shellFixture) entries(kind string) []map[string]any {
	var found []map[string]any
	all, _, _ := f.log.ReadSince(0)
	for _, entry := range all {
		var payload map[string]any
		if entry.Kind == kind && json.Unmarshal(entry.Payload, &payload) == nil {
			found = append(found, payload)
		}
	}
	return found
}

// waitFor returns once the log holds an entry of kind that match accepts.
func (f *shellFixture) waitFor(t *testing.T, kind string, match func(map[string]any) bool) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	for {
		changed := f.log.Changed()
		for _, payload := range f.entries(kind) {
			if match(payload) {
				return
			}
		}
		select {
		case <-changed:
		case <-ctx.Done():
			t.Fatalf("no %s entry matched", kind)
		}
	}
}

func TestExecLogsOneRowAsksOnceAndRunsWithTheAgentEnvironment(t *testing.T) {
	f := newShellFixture(t)
	f.answer(t, "allow")
	if err := os.Mkdir(filepath.Join(f.dir, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	status, result, body := f.exec(t, ExecRequest{Cmd: "printf '%s' \"$AGENT_ONLY\"; pwd; exit 4", Cwd: "sub", Cell: "cell-9"})
	want, _ := filepath.EvalSymlinks(filepath.Join(f.dir, "sub"))
	if status != http.StatusOK || result.ExitCode != 4 || !strings.HasPrefix(result.Output, "agent-env") || !strings.Contains(result.Output, want) {
		t.Fatalf("status=%d result=%+v body=%q want dir %s", status, result, body, want)
	}
	rows, asks := f.entries("tool_call"), f.entries("permission_request")
	last := rows[len(rows)-1]
	if len(rows) != 1 || len(asks) != 1 || last["_cell"] != "cell-9" || last["kind"] != "execute" || last["title"] != "printf '%s' \"$AGENT_ONLY\"; pwd; exit 4" || asks[0]["toolCallId"] != last["toolCallId"] {
		t.Fatalf("rows=%v asks=%v", rows, asks)
	}
	updates := f.entries("tool_call_update")
	if update := updates[len(updates)-1]; update["status"] != "failed" || update["_cell"] != "cell-9" || !strings.HasPrefix(update["rawOutput"].(string), "agent-env") {
		t.Fatalf("updates = %v", updates)
	}
}

func TestCodeModeGitIdentityIsReadForEachChatCommand(t *testing.T) {
	var rotated atomic.Bool
	gateway := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.RawQuery != "git=1&masked=1" {
			t.Error("command requested the full agent environment, or did not say it redacts")
		}
		var token string
		switch r.URL.Path {
		case "/api/sessions/work/agent-env":
			token = "fixture-work"
			if rotated.Load() {
				token = "fixture-rotated"
			}
		case "/api/sessions/personal/agent-env":
			token = "fixture-personal"
		default:
			t.Error("unexpected session")
		}
		w.Header().Set("X-Agentpack-Agent-Env", "git")
		secrets := AgentSecrets{Env: map[string]string{"GH_TOKEN": token}, Credentials: []string{"giti-fixture"}}
		if rotated.Load() && r.URL.Path == "/api/sessions/work/agent-env" {
			secrets.Env["OPENAI_API_KEY"], secrets.Masked = "sk-fixture-named", []string{"OPENAI_API_KEY"}
		}
		if rotated.Load() && r.URL.Path == "/api/sessions/personal/agent-env" {
			// Only a project secret: no connection or Git identity is listed in Credentials.
			secrets = AgentSecrets{Env: map[string]string{"OPENROUTER_API_KEY": "sk-fixture-project"}, Masked: []string{"OPENROUTER_API_KEY"}}
		}
		WriteJSON(w, secrets)
	}))
	t.Cleanup(gateway.Close)
	home := t.TempDir()
	if err := os.Mkdir(filepath.Join(home, "network"), 0700); err != nil {
		t.Fatal(err)
	}
	record, err := json.Marshal(NodeRecord{Address: gateway.Listener.Addr().String(), Secret: strings.Repeat("a", 64)})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "network", "node.json"), record, 0600); err != nil {
		t.Fatal(err)
	}
	work, personal := newShellFixture(t), newShellFixture(t)
	// Use one adapter/base environment for both shells, with the wrong inherited login.
	// A test run from an agent chat inherits that chat's marker; this fixture sets its own.
	base := slices.DeleteFunc(append([]string(nil), work.shell.env...), func(entry string) bool { return strings.HasPrefix(entry, sharedEnvMarker+"=") })
	base = append(base, "GH_TOKEN=fixture-ambient", sharedEnvMarker+"=CODEX_CONFIG")
	for id, fixture := range map[string]*shellFixture{"work": work, "personal": personal} {
		fixture.shell.env = base
		fixture.shell.secretsHome, fixture.shell.sessionID = home, id
		fixture.client.AutoApprove = func() bool { return true }
	}
	check := func(f *shellFixture, identity string) {
		t.Helper()
		status, result, body := f.exec(t, ExecRequest{Cmd: "test \"$GH_TOKEN\" = fixture-" + identity + " && test \"$AGENTPACK_SHARED_ENV\" = CODEX_CONFIG,GH_TOKEN && printf '%s' \"$GH_TOKEN\""})
		if status != http.StatusOK || result.ExitCode != 0 || result.Output != "[redacted]" || strings.Contains(body, "fixture-"+identity) {
			t.Fatalf("command did not receive its chat's Git identity, marked for DropSharedEnv, with redacted output: %d %d %q", status, result.ExitCode, result.Output)
		}
	}
	check(work, "work")
	check(personal, "personal")
	rotated.Store(true)
	// The person named a Vault secret in the work chat: its next command has it, redacted from output.
	status, result, body := work.exec(t, ExecRequest{Cmd: "test \"$GH_TOKEN\" = fixture-rotated && printf '%s' \"$OPENAI_API_KEY\""})
	if status != http.StatusOK || result.ExitCode != 0 || result.Output != "[redacted]" || strings.Contains(body, "sk-fixture-named") {
		t.Fatalf("the named secret did not reach the next command, redacted: %d %+v", status, result)
	}
	if _, result, _ := personal.exec(t, ExecRequest{Cmd: "printf '%s' \"${OPENAI_API_KEY-unset}\""}); result.Output != "unset" {
		t.Fatal("another chat's command got the named secret")
	}
	// The project's Vault secret reaches a command even with nothing else to give, redacted.
	if _, result, body := personal.exec(t, ExecRequest{Cmd: "test ${#OPENROUTER_API_KEY} = 18 && printf '%s' \"$OPENROUTER_API_KEY\""}); result.ExitCode != 0 || result.Output != "[redacted]" || strings.Contains(body, "sk-fixture-project") {
		t.Fatalf("the project secret did not reach the command, redacted: %+v", result)
	}
}

// A Vault variable a chat's command gets is redacted from what the command returns to the agent.
func TestRunCommandRedactsVaultVariables(t *testing.T) {
	env := []string{"PATH=" + os.Getenv("PATH"), "OPENAI_API_KEY=sk-synthetic-value", "OTHER=plain-value", maskedEnvMarker + "=OPENAI_API_KEY"}
	command := "printf '%s %s' \"$OPENAI_API_KEY\" \"$OTHER\"; printf '%s' \"$OPENAI_API_KEY\" >&2"
	if runtime.GOOS == "windows" {
		command = `[Console]::Out.Write($env:OPENAI_API_KEY + " " + $env:OTHER); [Console]::Error.Write($env:OPENAI_API_KEY)`
	}
	result, err := RunCommand(t.Context(), t.TempDir(), env, ExecRequest{Cmd: command})
	if err != nil || strings.Contains(result.Output, "sk-") || !strings.Contains(result.Output, "plain-value") || result.Stdout != "[redacted] plain-value" || result.Stderr != "[redacted]" {
		t.Fatalf("%+v %v", result, err)
	}
}

func TestExecAbsoluteCwdAndTimeout(t *testing.T) {
	f := newShellFixture(t)
	f.answer(t, "allow")
	other, _ := filepath.EvalSymlinks(t.TempDir())
	if _, result, _ := f.exec(t, ExecRequest{Cmd: "pwd", Cwd: other}); strings.TrimSpace(result.Output) != other {
		t.Fatalf("absolute cwd ran in %q, want %q", result.Output, other)
	}
	if status, _, body := f.exec(t, ExecRequest{Cmd: "sleep 30", TimeoutMS: 50}); status != http.StatusConflict || !strings.Contains(body, "timed out") {
		t.Fatalf("timeout = %d %q", status, body)
	}
}

func TestExecBypassAutoApprovesLocally(t *testing.T) {
	f := newShellFixture(t)
	f.client.AutoApprove = func() bool { return true }
	if status, result, _ := f.exec(t, ExecRequest{Cmd: "echo hi"}); status != http.StatusOK || result.Output != "hi\n" {
		t.Fatalf("status=%d result=%+v", status, result)
	}
	if asks := f.entries("permission_request"); len(asks) != 0 {
		t.Fatalf("bypass still asked: %v", asks)
	}
}

func TestExecRejectedPermissionIsAnErrorAndFailsTheRow(t *testing.T) {
	f := newShellFixture(t)
	f.answer(t, "reject")
	marker := filepath.Join(f.dir, "ran")
	status, _, body := f.exec(t, ExecRequest{Cmd: "touch " + marker})
	if status != http.StatusConflict || body != "permission denied" {
		t.Fatalf("status=%d body=%q", status, body)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("a rejected command ran")
	}
	updates := f.entries("tool_call_update")
	if len(updates) != 1 || updates[0]["status"] != "failed" || updates[0]["rawOutput"] != "permission denied" {
		t.Fatalf("updates = %v", updates)
	}
}

func TestExecRunsPreAndPostToolUseHooksAndADenyBlocks(t *testing.T) {
	f := newShellFixture(t)
	f.client.AutoApprove = func() bool { return true }
	specs := t.TempDir()
	write := func(name string, spec hooks.ExecutionSpec) {
		data, _ := json.Marshal(spec)
		if err := os.WriteFile(filepath.Join(specs, name), data, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	seen := filepath.Join(f.dir, "post-input")
	write("pre.json", hooks.ExecutionSpec{Target: harness.Claude, Event: hooks.PreToolUse, Matcher: "Bash", WorkingDir: specs, Handler: hooks.Handler{Kind: hooks.CommandHandler,
		Command: `if grep -q 'rm -rf' ; then printf '{"decision":"deny","message":"no rm"}'; exit 2; fi`}})
	write("post.json", hooks.ExecutionSpec{Target: harness.Claude, Event: hooks.PostToolUse, Matcher: "Bash", WorkingDir: specs, Handler: hooks.Handler{Kind: hooks.CommandHandler, Command: "cat > " + seen}})
	f.shell.staged.renderer, f.shell.staged.specs = claude.HookRenderer{}, specs

	if status, result, body := f.exec(t, ExecRequest{Cmd: "echo fine"}); status != http.StatusOK || result.Output != "fine\n" {
		t.Fatalf("allowed command: %d %+v %q", status, result, body)
	}
	input, err := os.ReadFile(seen)
	if err != nil || !strings.Contains(string(input), `"tool_name":"Bash"`) || !strings.Contains(string(input), `"output":"fine\n"`) || !strings.Contains(string(input), `"command":"echo fine"`) {
		t.Fatalf("PostToolUse input = %s, %v", input, err)
	}
	victim := filepath.Join(f.dir, "victim")
	if err := os.WriteFile(victim, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	status, _, body := f.exec(t, ExecRequest{Cmd: "rm -rf " + victim})
	if status != http.StatusConflict || body != "no rm" {
		t.Fatalf("denied command: %d %q", status, body)
	}
	if _, err := os.Stat(victim); err != nil {
		t.Fatal("a hook deny did not block the command")
	}

	// Code mode's file tools run the hooks of the agent's own file tools.
	edited := filepath.Join(f.dir, "edit-input")
	write("pre-edit.json", hooks.ExecutionSpec{Target: harness.Claude, Event: hooks.PreToolUse, Matcher: "Edit", WorkingDir: specs, Handler: hooks.Handler{Kind: hooks.CommandHandler,
		Command: `if grep -q locked ; then printf '{"decision":"deny","message":"locked"}'; exit 2; fi`}})
	write("post-edit.json", hooks.ExecutionSpec{Target: harness.Claude, Event: hooks.PostToolUse, Matcher: "Edit|Write", WorkingDir: specs, Handler: hooks.Handler{Kind: hooks.CommandHandler, Command: "cat > " + edited}})
	if err := os.WriteFile(filepath.Join(f.dir, "a.txt"), []byte("one\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if status, _, body := f.exec(t, ExecRequest{File: &FileOp{Op: "edit", Path: "a.txt", Old: "one", New: "two"}}); status != http.StatusOK {
		t.Fatalf("edit: %d %q", status, body)
	}
	if input, err := os.ReadFile(edited); err != nil || !strings.Contains(string(input), `"tool_name":"Edit"`) || !strings.Contains(string(input), `"file_path":"`+filepath.Join(f.dir, "a.txt")+`"`) {
		t.Fatalf("PostToolUse Edit input = %s, %v", input, err)
	}
	if status, _, body := f.exec(t, ExecRequest{File: &FileOp{Op: "edit", Path: "a.txt", Old: "two", New: "locked"}}); status != http.StatusConflict || body != "locked" {
		t.Fatalf("denied edit: %d %q", status, body)
	}
	if data, _ := os.ReadFile(filepath.Join(f.dir, "a.txt")); string(data) != "two\n" {
		t.Fatalf("a hook deny did not block the edit: %q", data)
	}
}

func TestExecCancelledRequestKillsTheCommandAndFailsTheRow(t *testing.T) {
	f := newShellFixture(t)
	f.client.AutoApprove = func() bool { return true }
	started := filepath.Join(f.dir, "started")
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan error, 1)
	go func() {
		response, err := f.post(ctx, "/exec", ExecRequest{Cmd: "sleep 60 & touch " + started + "; wait", Cell: "cell-1"})
		if err == nil {
			response.Body.Close()
		}
		done <- err
	}()
	for {
		if _, err := os.Stat(started); err == nil {
			break
		}
		select {
		case <-time.After(time.Millisecond):
		case <-ctx.Done():
			t.Fatal("command did not start")
		}
	}
	cancel()
	<-done
	f.waitFor(t, "tool_call_update", func(update map[string]any) bool { return update["status"] == "failed" })
}

func TestExecWithoutChatShellAsksToRestart(t *testing.T) {
	f := newShellFixture(t)
	conv := NewConversationSession(nil, nil)
	worker, err := WorkerHandler(t.Context(), nil, conv, strings.Repeat("s", 64), t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(worker)
	defer server.Close()
	f.url = server.URL
	if status, _, body := f.exec(t, ExecRequest{Cmd: "true"}); status != http.StatusConflict || !strings.Contains(body, "Restart the chat") {
		t.Fatalf("status=%d body=%q", status, body)
	}
}

// A command for another machine asks even where the chat bypasses permissions, and its one row
// is finished by the gateway once the machine answered.
// Bypass answers a command for another machine, as it would for a helper started there.
func TestExecAskForAnotherMachineFollowsBypassAndDoneFinishesTheRow(t *testing.T) {
	f := newShellFixture(t)
	f.client.AutoApprove = func() bool { return true }
	f.answer(t, "allow")
	response, err := f.post(t.Context(), "/exec/ask", ExecRequest{Cmd: "make test", Machine: "kyiv-grid", Node: "n1", Cell: "cell-2"})
	if err != nil || response.StatusCode != http.StatusOK {
		t.Fatalf("ask = %v %v", response, err)
	}
	var asked struct{ Call string }
	if err := json.NewDecoder(response.Body).Decode(&asked); err != nil || asked.Call == "" {
		t.Fatalf("ask answer = %+v %v", asked, err)
	}
	rows, asks := f.entries("tool_call"), f.entries("permission_request")
	if len(rows) != 1 || rows[0]["title"] != "kyiv-grid: make test" || rows[0]["_cell"] != "cell-2" || len(asks) != 0 {
		t.Fatalf("rows=%v asks=%v", rows, asks)
	}
	done, err := f.post(t.Context(), "/exec/done", ExecFinish{Call: asked.Call, Cell: "cell-2", Result: ExecLogResult{Output: "ok\n"}})
	if err != nil || done.StatusCode != http.StatusOK {
		t.Fatalf("done = %v %v", done, err)
	}
	updates := f.entries("tool_call_update")
	if len(updates) != 1 || updates[0]["status"] != "completed" || updates[0]["rawOutput"] != "ok\n" || updates[0]["toolCallId"] != asked.Call {
		t.Fatalf("updates = %v", updates)
	}
}

func TestExecAskRejectedEndsTheRowAndRunsNothing(t *testing.T) {
	f := newShellFixture(t)
	f.answer(t, "reject")
	denied, err := f.post(t.Context(), "/exec/ask", ExecRequest{Cmd: "make deploy", Machine: "kyiv-grid"})
	if err != nil || denied.StatusCode != http.StatusConflict {
		t.Fatalf("denied ask = %v %v", denied, err)
	}
	if updates := f.entries("tool_call_update"); len(updates) != 1 || updates[0]["status"] != "failed" || updates[0]["rawOutput"] != "permission denied" {
		t.Fatalf("updates = %v", updates)
	}
}

func TestWorkerRecordsScriptFailureAsAnExecuteRow(t *testing.T) {
	f := newShellFixture(t)
	const cell = "1234567890abcdef"
	code := "const message = 'boom'\nthrow Error(message)"
	for _, update := range []CellScriptUpdate{
		{CellID: cell, Code: &code},
		{CellID: cell, Result: json.RawMessage("{\"cell_id\":\"" + cell + "\",\"error\":\"boom\",\"line\":2}")},
	} {
		response, err := f.post(t.Context(), "/exec/script", update)
		if err != nil {
			t.Fatal(err)
		}
		response.Body.Close()
		if response.StatusCode != http.StatusOK {
			t.Fatalf("script update returned %s", response.Status)
		}
	}
	entries := f.log.Snapshot()
	state := acp.ReduceLog(entries)
	if len(state.Items) != 1 || len(state.Waiting) != 0 {
		t.Fatalf("script thread: %+v", state)
	}
	var row struct {
		Call   string                `json:"toolCallId"`
		Title  string                `json:"title"`
		Cell   string                `json:"_cell"`
		Status string                `json:"status"`
		Input  struct{ Code string } `json:"rawInput"`
		Output struct {
			Error string
			Line  int
		} `json:"rawOutput"`
	}
	if err := json.Unmarshal(state.Items[0].Data, &row); err != nil || row.Call != acp.ScriptCallPrefix+cell ||
		row.Title != "execute" || row.Cell != "" || row.Status != "failed" || row.Input.Code != code || row.Output.Error != "boom" || row.Output.Line != 2 {
		t.Fatalf("script row: %s (%v)", state.Items[0].Data, err)
	}
	if items, _ := Transcript(entries); len(items) != 0 {
		t.Fatalf("gateway rows appeared in the agent transcript: %+v", items)
	}
}

func TestWorkerKeepsScriptIdentityWithLargeSource(t *testing.T) {
	log := acp.NewEventLog(0)
	shell := chatShell{client: &acp.HarnessClient{Log: log}}
	code := strings.Repeat("<", 768<<10)
	const cell = "1234567890abcdef"
	if err := shell.logScript(CellScriptUpdate{CellID: cell, Code: &code}); err != nil {
		t.Fatal(err)
	}
	entries := log.Snapshot()
	if len(entries) != 1 || !bytes.Contains(entries[0].Payload, []byte(acp.ScriptCallPrefix+cell)) || len(entries[0].Payload) > 1024 {
		t.Fatalf("expected a bounded execute row for %s, got %d entries", cell, len(entries))
	}
}

func TestCatalogToolWorkerRows(t *testing.T) {
	log := acp.NewEventLog(0)
	broker := acp.NewBroker(nil, nil, nil, nil)
	client := acp.NewHarnessClient(t.TempDir(), log, broker)
	t.Cleanup(func() { _ = client.Terminals.Close() })
	conv := NewConversationSession(log, broker)
	conv.setShell(&chatShell{client: client, life: t.Context()})
	secret := strings.Repeat("s", 64)
	worker, err := WorkerHandler(t.Context(), nil, conv, secret, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	post := func(path string, body any) *httptest.ResponseRecorder {
		t.Helper()
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		request := httptest.NewRequestWithContext(t.Context(), http.MethodPost, path, bytes.NewReader(data))
		request.Header.Set("Authorization", "Bearer "+secret)
		response := httptest.NewRecorder()
		worker.ServeHTTP(response, request)
		return response
	}
	start := post("/exec/start", CellToolStart{Cell: "c1", Title: "list_nodes", Input: json.RawMessage(`{"node":"local"}`)})
	var id struct{ Call string }
	if start.Code != http.StatusOK || json.Unmarshal(start.Body.Bytes(), &id) != nil || id.Call == "" {
		t.Fatalf("start: %d %s", start.Code, start.Body)
	}
	result := ExecLogResult{Output: "cut" + strings.Repeat("x", ExecLoggedOutputLimit)}
	if response := post("/exec/done", ExecFinish{Call: id.Call, Cell: "c1", Result: result}); response.Code != http.StatusOK {
		t.Fatalf("finish: %d %s", response.Code, response.Body)
	}
	if response := post("/exec/done", ExecFinish{Call: id.Call, Cell: "c1", Error: "tool failed"}); response.Code != http.StatusOK {
		t.Fatalf("failure: %d %s", response.Code, response.Body)
	}
	if response := post("/exec/start", map[string]string{"unexpected": "field"}); response.Code != http.StatusBadRequest {
		t.Fatalf("bad start: %d %s", response.Code, response.Body)
	}
	f := &shellFixture{log: log}
	calls, updates := f.entries("tool_call"), f.entries("tool_call_update")
	if len(calls) != 1 || calls[0]["title"] != "list_nodes" || calls[0]["status"] != "in_progress" ||
		calls[0]["toolCallId"] != id.Call || calls[0]["_cell"] != "c1" ||
		calls[0]["rawInput"].(map[string]any)["node"] != "local" {
		t.Fatalf("calls: %v", calls)
	}
	if len(updates) != 2 || updates[0]["status"] != "completed" || updates[1]["status"] != "failed" ||
		updates[0]["rawOutput"] != result.Output[3:] || updates[1]["rawOutput"] != "tool failed" {
		t.Fatalf("unexpected tool updates (%d)", len(updates))
	}
	for _, update := range updates {
		if update["toolCallId"] != id.Call || update["_cell"] != "c1" {
			t.Fatalf("update lost row identity: %v", update)
		}
	}
}
