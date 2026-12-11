package gateway

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/hooks"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

// execCalls records what a fake chat worker was asked, in order: "path body".
type execCalls struct {
	mu    sync.Mutex
	calls []string
}

func (c *execCalls) list() []string {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]string(nil), c.calls...)
}

// execWorker stands in for chat id's worker: answer gives the status and body of each route.
func execWorker(t *testing.T, h *oauthHarness, id string, answer func(path string) (int, string)) *execCalls {
	t.Helper()
	calls := &execCalls{}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		calls.mu.Lock()
		calls.calls = append(calls.calls, r.URL.Path+" "+string(body))
		calls.mu.Unlock()
		status, text := answer(r.URL.Path)
		w.WriteHeader(status)
		_, _ = w.Write([]byte(text))
	}))
	t.Cleanup(server.Close)
	data, _ := json.Marshal(network.WorkerRecord{ID: id, Address: strings.TrimPrefix(server.URL, "http://"), Secret: strings.Repeat("s", 64)})
	if err := os.WriteFile(filepath.Join(h.gateway.options.Home, "network", "sessions", id, "worker.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	return calls
}

func execCtx(t *testing.T) context.Context {
	return session.WithActor(t.Context(), session.Actor{Kind: "mcp", User: testBrowserEmail, Node: session.LocalHostname()})
}

func okWorker(path string) (int, string) {
	if path == "/exec/start" {
		return http.StatusOK, `{"call":"cell-1"}`
	}
	if path == "/exec/ask" {
		return http.StatusOK, `{"call":"sh-1"}`
	}
	return http.StatusOK, `{"exit_code":0,"output":"here\n","truncated":false}`
}

func TestLogCellScriptToleratesAnOlderWorker(t *testing.T) {
	h := newOAuthHarness(t)
	chatFixture(t, h, "session-a", "")
	code := "// @exec: {}\nreturn 42"
	update := network.CellScriptUpdate{CellID: "1234567890abcdef", Code: &code}
	for _, status := range []int{http.StatusOK, http.StatusNotFound, http.StatusInternalServerError} {
		calls := execWorker(t, h, "session-a", func(string) (int, string) {
			return status, `{"done":true}`
		})
		if supportsScriptRows := h.gateway.LogCellScript(execCtx(t), "session-a", update); supportsScriptRows != (status != http.StatusNotFound) {
			t.Fatalf("worker status %d: supports script rows=%t", status, supportsScriptRows)
		}
		got := calls.list()
		if len(got) != 1 {
			t.Fatalf("worker calls: %v", got)
		}
		path, body, _ := strings.Cut(got[0], " ")
		var logged network.CellScriptUpdate
		if path != "/exec/script" || json.Unmarshal([]byte(body), &logged) != nil ||
			logged.CellID != update.CellID || logged.Code == nil || *logged.Code != code {
			t.Fatalf("script update: %v", got)
		}
	}
}

func TestExecOnTheChatsMachineGoesToItsWorker(t *testing.T) {
	h := newOAuthHarness(t)
	chatFixture(t, h, "session-a", "")
	calls := execWorker(t, h, "session-a", okWorker)
	local, _ := h.gateway.store.NodeID(t.Context())
	for _, node := range []string{"", local} {
		result, err := h.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "make test", Cwd: "sub", Cell: "c1", Node: node})
		if err != nil || result.Output != "here\n" {
			t.Fatalf("node %q: %+v %v", node, result, err)
		}
	}
	want := `/exec {"cmd":"make test","cwd":"sub","cell":"c1"`
	if got := calls.list(); len(got) != 2 || !strings.HasPrefix(got[0], want) {
		t.Fatalf("worker calls = %q", got)
	}
}

func TestExecReportsTheWorkersRefusalAndAMissingChat(t *testing.T) {
	h := newOAuthHarness(t)
	chatFixture(t, h, "session-a", "")
	execWorker(t, h, "session-a", func(string) (int, string) { return http.StatusConflict, "permission denied\n" })
	if _, err := h.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "ls"}); err == nil || err.Error() != "permission denied" {
		t.Fatalf("refusal = %v", err)
	}
	execWorker(t, h, "session-a", func(string) (int, string) { return http.StatusNotFound, "404 page not found" })
	if _, err := h.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "ls"}); err == nil || !strings.Contains(err.Error(), "needs a restart") {
		t.Fatalf("an old worker = %v", err)
	}
	if _, err := h.gateway.Exec(execCtx(t), "session-nobody", network.ExecRequest{Cmd: "ls"}); err == nil {
		t.Fatal("a missing chat ran a command")
	}
}

// remoteExec is a chat on machine one and the machine two it runs commands on.
func remoteExec(t *testing.T) (one, two *oauthHarness, idTwo string, calls *execCalls) {
	t.Helper()
	if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
		t.Skip("this fixture uses Unix shell commands")
	}
	one, two, _, idTwo = meshPair(t)
	chatFixture(t, one, "session-a", "")
	if _, err := one.gateway.store.DB.Exec("UPDATE sessions SET directory='/work/proj' WHERE id='session-a'"); err != nil {
		t.Fatal(err)
	}
	if _, err := one.gateway.store.DB.Exec("INSERT INTO mesh_nodes(node_id,name) VALUES (?,'kyiv-grid')", idTwo); err != nil {
		t.Fatal(err)
	}
	return one, two, idTwo, execWorker(t, one, "session-a", okWorker)
}

func TestExecOnAnotherMachineAsksThenRunsThereThenFinishesTheRow(t *testing.T) {
	one, two, idTwo, calls := remoteExec(t)
	project := filepath.Join(t.TempDir(), "proj")
	if err := os.Mkdir(project, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), two.gateway.store.DB, session.SessionInfo{ID: "session-b", Harness: "claude", Transport: "acp", Directory: project}); err != nil {
		t.Fatal(err)
	}
	// Without cwd the command runs in the machine's recent folder named like the chat's.
	result, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "pwd; echo problem >&2; exit 2", Node: idTwo, Cell: "c1"})
	want, _ := filepath.EvalSymlinks(project)
	gotDir, _ := filepath.EvalSymlinks(strings.TrimSpace(result.Stdout)) // pwd may print the logical path (macOS /var)
	if err != nil || result.ExitCode != 2 || gotDir != want || result.Stderr != "problem\n" {
		t.Fatalf("result = %+v, %v (want dir %s)", result, err, want)
	}
	got := calls.list()
	if len(got) != 2 || !strings.HasPrefix(got[0], `/exec/ask {"cmd":"pwd;`) || !strings.Contains(got[0], `"machine":"kyiv-grid"`) || !strings.Contains(got[0], `"project":"proj"`) ||
		!strings.HasPrefix(got[1], `/exec/done {"call":"sh-1","cell":"c1","result":{"exit_code":2,"output":"`) || strings.Contains(got[1], `"error"`) || strings.Contains(got[1], `"stderr"`) {
		t.Fatalf("worker calls = %q", got)
	}
	// An explicit cwd is used as it is.
	if result, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "pwd", Cwd: os.TempDir(), Node: idTwo}); err != nil || strings.TrimSpace(result.Output) == "" {
		t.Fatalf("cwd result = %+v, %v", result, err)
	}
}

func TestExecOnAnotherMachineKeepsTheRowOutputBounded(t *testing.T) {
	one, _, idTwo, calls := remoteExec(t)
	output := "cut" + strings.Repeat("x", network.ExecLoggedOutputLimit)
	one.gateway.mcpNodes = func(string) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			network.WriteJSON(w, network.ExecResult{Output: output})
		})
	}
	got, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "true", Cwd: "/tmp", Node: idTwo, Cell: "c1"})
	if err != nil || got.Output != output {
		t.Fatalf("script received %d bytes: %v", len(got.Output), err)
	}
	sent := calls.list()
	var finish network.ExecFinish
	if len(sent) != 2 || !strings.HasPrefix(sent[1], "/exec/done ") ||
		json.Unmarshal([]byte(strings.TrimPrefix(sent[1], "/exec/done ")), &finish) != nil || finish.Result.Output != output[3:] {
		t.Fatalf("worker received %d calls and %d output bytes", len(sent), len(finish.Result.Output))
	}
}

func TestExecOnAnotherMachineWithoutAProjectAsksForCwd(t *testing.T) {
	one, _, idTwo, calls := remoteExec(t)
	_, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "ls", Node: idTwo})
	if err == nil || err.Error() != "pass cwd" {
		t.Fatalf("error = %v", err)
	}
	if got := calls.list(); len(got) != 2 || !strings.Contains(got[1], `"error":"pass cwd"`) {
		t.Fatalf("the row did not end with the error: %q", got)
	}
}

func TestExecOnAnotherMachineIsRefusedWhenTheChatRefuses(t *testing.T) {
	one, _, idTwo, _ := remoteExec(t)
	calls := execWorker(t, one, "session-a", func(path string) (int, string) {
		return http.StatusConflict, "permission denied"
	})
	marker := filepath.Join(t.TempDir(), "ran")
	if _, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "touch " + marker, Cwd: os.TempDir(), Node: idTwo}); err == nil || err.Error() != "permission denied" {
		t.Fatalf("error = %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("the command ran on the other machine without permission")
	}
	if got := calls.list(); len(got) != 1 {
		t.Fatalf("a refused command touched the row again: %q", got)
	}
}

func TestExecOnAnotherMachineSwitchIsReadOnEveryCall(t *testing.T) {
	one, _, idTwo, calls := remoteExec(t)
	if _, err := one.gateway.store.DB.Exec("INSERT INTO agent_defaults(key,value) VALUES ('remote_commands',0)"); err != nil {
		t.Fatal(err)
	}
	if _, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "ls", Cwd: os.TempDir(), Node: idTwo, Cell: "c1"}); err == nil || err.Error() != "Commands on other machines are off" {
		t.Fatalf("error = %v", err)
	}
	if got := calls.list(); len(got) != 2 || !strings.HasPrefix(got[0], `/exec/start {"cell":"c1","title":"sh"`) ||
		!strings.HasPrefix(got[1], `/exec/done {"call":"cell-1","cell":"c1"`) || !strings.Contains(got[1], `"error":"Commands on other machines are off"`) {
		t.Fatalf("expected one failed row and no permission prompt while the switch is off: %q", got)
	}
	if _, err := one.gateway.store.DB.Exec("UPDATE agent_defaults SET value=1 WHERE key='remote_commands'"); err != nil {
		t.Fatal(err)
	}
	if _, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "true", Cwd: os.TempDir(), Node: idTwo}); err != nil {
		t.Fatalf("switched back on: %v", err)
	}
}

func TestExecOnAnotherMachineReportsDeliveryFailures(t *testing.T) {
	const ambiguous = "The machine stopped responding. The request may have gone through."
	for status, want := range map[int]string{http.StatusNotFound: "kyiv-grid needs update", http.StatusBadGateway: ambiguous, http.StatusServiceUnavailable: "kyiv-grid is offline"} {
		one, _, idTwo, calls := remoteExec(t)
		one.gateway.mcpNodes = func(string) http.Handler {
			return http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { http.Error(w, ambiguous, status) })
		}
		if _, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "ls", Cwd: "/tmp", Node: idTwo}); err == nil || err.Error() != want {
			t.Fatalf("status %d: error = %v, want %q", status, err, want)
		}
		if got := calls.list(); len(got) != 2 || !strings.Contains(got[1], `"error":"`+want+`"`) {
			t.Fatalf("status %d: the row did not end with the error: %q", status, got)
		}
	}
}

func TestExecCancellingReachesTheMachineThatRunsTheCommand(t *testing.T) {
	one, two, idTwo, calls := remoteExec(t)
	remoteDone := make(chan struct{})
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		defer close(remoteDone)
		actor := session.Actor{Kind: "peer", Account: true, User: testBrowserEmail}
		two.gateway.serveExec(w, r.WithContext(session.WithActor(r.Context(), actor)))
	}))
	t.Cleanup(server.Close)
	target, err := url.Parse(server.URL)
	if err != nil {
		t.Fatal(err)
	}
	one.gateway.mcpNodes = func(string) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			mesh.ProxyTo(w, r, one.gateway, idTwo, target)
		})
	}
	started := filepath.Join(t.TempDir(), "started")
	ctx, cancel := context.WithTimeout(execCtx(t), 1500*time.Millisecond)
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, err := one.gateway.Exec(ctx, "session-a", network.ExecRequest{Cmd: "touch " + started + "; sleep 60", Cwd: os.TempDir(), Node: idTwo})
		done <- err
	}()
	for {
		if _, err := os.Stat(started); err == nil {
			break
		}
		select {
		case <-time.After(time.Millisecond):
		case err := <-done:
			t.Fatal("command ended early:", err)
		case <-ctx.Done():
			t.Fatal("remote shell did not start")
		}
	}
	cancel()
	select {
	case err := <-done:
		if err == nil {
			t.Fatal("a cancelled command succeeded")
		}
	case <-time.After(time.Second):
		t.Fatal("the remote command outlived its request")
	}
	select {
	case <-remoteDone:
	case <-time.After(time.Second):
		t.Fatal("cancellation did not reach the peer handler")
	}
	if got := calls.list(); len(got) != 2 || !strings.Contains(got[1], `"error":"context canceled"`) {
		t.Fatalf("the row did not end with the cancellation: %q", got)
	}
}

func TestServeExecRunsOnlyForAPeersAccount(t *testing.T) {
	h := newOAuthHarness(t)
	for _, actor := range []session.Actor{session.BrowserActor(testBrowserEmail), {Kind: "mcp", User: testBrowserEmail}, {Kind: "peer"}} {
		request := httptest.NewRequest(http.MethodPost, "/api/exec", strings.NewReader(`{"cmd":"true","cwd":"/tmp"}`))
		response := httptest.NewRecorder()
		h.gateway.serveExec(response, request.WithContext(session.WithActor(request.Context(), actor)))
		if response.Code != http.StatusForbidden {
			t.Fatalf("%+v ran a command here: %d", actor, response.Code)
		}
	}
	request := httptest.NewRequest(http.MethodPost, "/api/exec", strings.NewReader(`{"cmd":"true","cwd":"relative"}`))
	response := httptest.NewRecorder()
	h.gateway.serveExec(response, request.WithContext(session.WithActor(request.Context(), session.Actor{Kind: "peer", Account: true, User: testBrowserEmail})))
	if response.Code != http.StatusConflict || !strings.Contains(response.Body.String(), "absolute") {
		t.Fatalf("relative cwd: %d %s", response.Code, response.Body)
	}
}

func TestExecOnAnotherMachineUsesItsStagedHooks(t *testing.T) {
	one, _, idTwo, calls := remoteExec(t)
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	project := t.TempDir()
	cwd := filepath.Join(project, "sub")
	if err := os.Mkdir(cwd, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(paths.ManifestPath(project), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	const modeName = "guarded"
	if _, err := one.gateway.store.DB.Exec("UPDATE sessions SET mode=? WHERE id='session-a'", modeName); err != nil {
		t.Fatal(err)
	}
	stage, err := paths.BeginStagingGeneration(project, modeName)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(stage.Abort)
	bundle := filepath.Join(stage.Root(), "plugins", paths.StagedAgentpackBundleName)
	specs := hooks.HookAssetRoot(harness.Claude, bundle)
	if err := os.MkdirAll(specs, 0o700); err != nil {
		t.Fatal(err)
	}
	for event, command := range map[hooks.Event]string{
		hooks.PreToolUse:  `if grep -q ran; then printf '{"decision":"deny","message":"destination blocked"}'; fi`,
		hooks.PostToolUse: `cat > post.json`,
	} {
		data, err := json.Marshal(hooks.ExecutionSpec{Target: harness.Claude, Event: event, Matcher: "Bash", WorkingDir: specs,
			Handler: hooks.Handler{Kind: hooks.CommandHandler, Command: command}})
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(specs, string(event)+".json"), data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	if err := stage.Commit(); err != nil {
		t.Fatal(err)
	}
	if err := packSync.WriteLaunchDigest(project, modeName, harness.Claude, "fixture"); err != nil {
		t.Fatal(err)
	}

	for _, name := range []string{"current", "launch record", "sync record"} {
		t.Run(name, func(t *testing.T) {
			if name == "launch record" {
				next, err := paths.BeginStagingGeneration(project, modeName)
				if err != nil {
					t.Fatal(err)
				}
				defer next.Abort()
				if err := next.Commit(); err != nil {
					t.Fatal(err)
				}
			}
			if name == "sync record" {
				launch, err := paths.LaunchSyncStatePath(project, modeName, string(harness.Claude))
				if err != nil {
					t.Fatal(err)
				}
				synced := filepath.Join(filepath.Dir(launch), "synced-"+paths.ModePathComponent(modeName)+".json")
				if err := os.Rename(launch, synced); err != nil {
					t.Fatal(err)
				}
			}
			result, err := one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "echo allowed", Cwd: cwd, Node: idTwo})
			if err != nil || result.Stdout != "allowed\n" {
				t.Fatalf("allowed: result = %+v, %v", result, err)
			}
			post := filepath.Join(cwd, "post.json")
			body, err := os.ReadFile(post)
			if err != nil || !strings.Contains(string(body), `"stdout":"allowed\n"`) {
				t.Fatalf("PostToolUse: %s (%v)", body, err)
			}
			if err := os.Remove(post); err != nil {
				t.Fatal(err)
			}
			_, err = one.gateway.Exec(execCtx(t), "session-a", network.ExecRequest{Cmd: "touch ran", Cwd: cwd, Node: idTwo})
			if err == nil || err.Error() != "destination blocked" {
				t.Fatalf("deny = %v", err)
			}
			for _, name := range []string{"ran", "post.json"} {
				if _, err := os.Stat(filepath.Join(cwd, name)); !os.IsNotExist(err) {
					t.Fatalf("%s was created after a hook denial: %v", name, err)
				}
			}
			got := calls.list()
			if len(got) < 2 || !strings.HasPrefix(got[len(got)-2], "/exec/ask ") || !strings.Contains(got[len(got)-1], `"error":"destination blocked"`) {
				t.Fatalf("worker calls = %q", got)
			}
		})
	}
}
