package gateway

import (
	"encoding/base64"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestProjectAppGitIdentityAndWorktree(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("fixture uses sh")
	}
	const token = "fixture-github-app-token"
	basic := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + token))
	dependency := gitRepo(t)
	git(t, dependency, "update-server-info")
	files := http.StripPrefix("/dependency.git", http.FileServer(http.Dir(filepath.Join(dependency, ".git"))))
	var denied, authorized atomic.Int32
	remote := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Basic "+basic {
			denied.Add(1)
			w.Header().Set("WWW-Authenticate", `Basic realm="Git fixture"`)
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		authorized.Add(1)
		files.ServeHTTP(w, r)
	}))
	defer remote.Close()
	checkout := gitRepo(t)
	write(t, filepath.Join(checkout, ".gitmodules"), "[submodule \"dependency\"]\n\tpath = dependency\n\turl = git@github.com:fixture/dependency.git\n")
	git(t, checkout, "add", ".gitmodules")
	git(t, checkout, "update-index", "--add", "--cacheinfo", "160000,"+git(t, dependency, "rev-parse", "HEAD")+",dependency")
	git(t, checkout, "commit", "-qm", "Add private dependency")
	worktree := filepath.Join(t.TempDir(), "requested")
	git(t, checkout, "worktree", "add", "-qb", "requested", worktree)
	worktree, err := filepath.EvalSymlinks(worktree)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(worktree, "README.md"), "requested worktree\n")

	h := newOAuthHarness(t)
	g := h.gateway
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation=? WHERE email=?", "app-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	chatToken := chatFixture(t, h, "session-app-browser", "")
	if _, err := g.store.DB.Exec("UPDATE sessions SET directory=?,started_by=json_set(started_by,'$.incarnation','app-owner') WHERE id='session-app-browser'", checkout); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(g.local)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(g.options.Home, "network", "node.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	client := mcpClient(t, h, chatToken)
	if result, out := callTool(t, client, "list_apps", nil); result.IsError || !strings.Contains(out, `"apps":[]`) {
		t.Fatalf("expected an empty project: %s", out)
	}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	prepare := `set -eu
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
header=$(git config --get-urlmatch http.extraHeader https://github.com/fixture/dependency.git || :)
if git config --get-urlmatch http.extraHeader https://example.invalid/fixture/dependency.git >/dev/null; then exit 90; fi
printf 'prepare-token=%s\nprepare-basic=%s\n' "${GH_TOKEN:-}" "${header##* }"
git -c 'url.REMOTE/.insteadOf=git@github.com:fixture/' -c "http.REMOTE/.extraHeader=$header" submodule update --init
test "$(git ls-remote --get-url git@github.com:fixture/dependency.git)" = 'https://github.com/fixture/dependency.git'
test "$(git ls-remote --get-url ssh://git@github.com/fixture/dependency.git)" = 'https://github.com/fixture/dependency.git'
test -s dependency/README.md`
	app := map[string]any{
		"prepare": []string{strings.ReplaceAll(prepare, "REMOTE", remote.URL)},
		"run":     `set -eu; test -n "$GH_TOKEN"; test "$GH_TOKEN" = "$GITHUB_TOKEN"; test "$GH_TOKEN" = "$NODE_AUTH_TOKEN"; printf 'run-token=%s\n' "$GH_TOKEN"; APP_TEST_HTTP=1 exec '` + strings.ReplaceAll(exe, "'", "'\\''") + "' -test.run=^TestProjectAppHTTPChild$",
	}
	define := map[string]any{"name": "demo", "app": app}
	other, err := g.CreateGitIdentity(t.Context(), "other@example.com", GitIdentityInput{Name: "Other", Email: "other@example.com"}, state.GitIdentitySecret{GHToken: token})
	if err != nil {
		t.Fatal(err)
	}
	app["git_identity"] = other.ID
	if result, out := callTool(t, client, "define_app", define); !result.IsError || !strings.Contains(out, "this account") {
		t.Fatal("an app must refuse another account's Git identity with a suggested fix")
	}
	mine, err := g.CreateGitIdentity(t.Context(), testBrowserEmail, GitIdentityInput{Name: "App", Email: testBrowserEmail}, state.GitIdentitySecret{GHToken: token})
	if err != nil {
		t.Fatal(err)
	}
	app["git_identity"] = mine.ID
	if result, out := callTool(t, client, "define_app", define); result.IsError {
		t.Fatalf("define bound: %s", out)
	}
	t.Run("bound worktree", func(t *testing.T) {
		args := map[string]any{"name": "demo", "directory": worktree}
		defer callTool(t, client, "stop_app", args)
		result, out := callTool(t, client, "start_app", args)
		var run appCopy
		if strings.Contains(out, token) || strings.Contains(out, basic) {
			t.Fatal("start returned a GitHub credential")
		}
		if result.IsError || json.Unmarshal([]byte(out), &run) != nil || run.State != "running" || run.Directory != worktree || run.URL == "" || authorized.Load() == 0 {
			t.Fatalf("start bound in %s: %s", worktree, out)
		}
		res, err := (&http.Client{Timeout: 5 * time.Second}).Get(run.URL)
		if err != nil {
			t.Fatal(err)
		}
		body, err := io.ReadAll(res.Body)
		res.Body.Close()
		if err != nil || string(body) != "requested worktree\n" {
			t.Fatalf("app at %s served %q, want the worktree's file (%v)", run.URL, body, err)
		}
		result, logs := callTool(t, client, "read_app_logs", args)
		if result.IsError || strings.Contains(logs, token) || strings.Contains(logs, basic) ||
			!strings.Contains(logs, "prepare-token=[redacted]") || !strings.Contains(logs, "prepare-basic=[redacted]") || !strings.Contains(logs, "run-token=[redacted]") {
			t.Fatal("app logs must redact raw and Git HTTP tokens from prepare and run")
		}
		if config := git(t, filepath.Join(worktree, "dependency"), "config", "--local", "--list"); strings.Contains(config, token) || strings.Contains(config, basic) {
			t.Fatal("the submodule's Git configuration contains credentials")
		}
	})
	t.Run("unbound checkout", func(t *testing.T) {
		delete(app, "git_identity")
		if result, out := callTool(t, client, "define_app", map[string]any{"name": "unbound", "app": app}); result.IsError {
			t.Fatalf("define unbound: %s", out)
		}
		if result, out := callTool(t, client, "start_app", map[string]any{"name": "unbound"}); result.IsError || !strings.Contains(out, `"error_code":"prepare_exit"`) || denied.Load() == 0 {
			t.Fatalf("unbound prepare must fail at the Git remote: %s", out)
		}
	})
}

func TestProjectAppHTTPChild(t *testing.T) {
	if os.Getenv("APP_TEST_HTTP") != "1" {
		return
	}
	err := http.ListenAndServe("127.0.0.1:"+os.Getenv("PORT"), http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.ServeFile(w, r, "README.md")
	}))
	if err != nil {
		t.Fatal(err)
	}
}

func TestProjectAppsOwnerAndVaultBoundary(t *testing.T) {
	g, origin := identityGateway(t, t.TempDir(), nil)
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = ? WHERE email=?", "fixture-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	owner, other := "owner-session", "other-session"
	testBrowserSession(t, g.auth, testBrowserEmail, owner)
	testBrowserSession(t, g.auth, "other@example.com", other)
	h := g.Handler()
	checkout := gitRepo(t)
	directory := "?directory=" + url.QueryEscape(checkout)
	if r := browserRequest(t, h, origin.String(), other, http.MethodGet, appRoutes+directory, nil); r.Code != 404 {
		t.Fatalf("non-owner app list status=%d", r.Code)
	}
	define := map[string]any{"directory": checkout, "app": map[string]any{"run": "echo demo"}}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, appRoutes+"/demo", define); r.Code != 200 {
		t.Fatalf("define status=%d body=%s", r.Code, r.Body.String())
	}
	secret := map[string]any{"directory": checkout, "entry": map[string]any{"secret": true}}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, appEnvRoutes+"/TOKEN", secret); r.Code != 200 || !strings.Contains(r.Body.String(), "next") {
		t.Fatalf("declare status=%d body=%s", r.Code, r.Body.String())
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPost, appRoutes+"/demo/start", map[string]any{"directory": checkout}); r.Code != 409 {
		t.Fatalf("unbound start status=%d", r.Code)
	}
	value := "fixture-vault-value"
	credential, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialEnv, "", "demo", map[string]string{"TOKEN": value})
	if err != nil {
		t.Fatal(err)
	}
	id, err := g.saveMCPCredential(t.Context(), credential)
	if err != nil {
		t.Fatal(err)
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, appEnvRoutes+"/TOKEN/binding", map[string]any{"directory": checkout, "credential_id": id}); r.Code != 200 || strings.Contains(r.Body.String(), value) {
		t.Fatalf("bind status=%d", r.Code)
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodGet, appRoutes+directory, nil); r.Code != 200 || !strings.Contains(r.Body.String(), "\"bound\":true") || strings.Contains(r.Body.String(), value) {
		t.Fatalf("list status=%d", r.Code)
	}
	ctx := t.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	var accountID string
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT incarnation FROM users WHERE email=?", testBrowserEmail).Scan(&accountID); err != nil {
		t.Fatal(err)
	}
	project, err := g.resolveAppProject(ctx, checkout)
	if err != nil {
		t.Fatal(err)
	}
	run := network.NewSessionID()
	row := state.AppInstance{NodeID: node, Directory: project.checkout, ProjectKey: project.key, RunID: run, Name: "demo", State: "starting", AccountID: accountID}
	if ok, err := g.store.ClaimApp(ctx, row, "", false); err != nil || !ok {
		t.Fatalf("claim=%v err=%v", ok, err)
	}
	workerDir := filepath.Join(g.options.Home, "network", "apps", run)
	if err := os.MkdirAll(workerDir, 0700); err != nil {
		t.Fatal(err)
	}
	worker := network.WorkerRecord{ID: run, Address: "127.0.0.1:12345", Secret: network.RandomToken()}
	if err := network.PublishWorkerEndpoint(workerDir, worker); err != nil {
		t.Fatal(err)
	}
	for _, attempt := range []struct {
		token  string
		status int
	}{{"wrong", 404}, {worker.Secret, 200}} {
		path := strings.Replace(network.AppEnvironmentPath, "{run}", run, 1)
		req := httptest.NewRequest(http.MethodGet, origin.String()+path, nil)
		req.Header.Set("Authorization", "Bearer "+g.local.Secret)
		req.Header.Set("Idempotency-Key", attempt.token)
		response := httptest.NewRecorder()
		h.ServeHTTP(response, req)
		if response.Code != attempt.status || strings.Contains(response.Body.String(), value) != (attempt.status == 200) {
			t.Fatalf("worker env status=%d, want %d", response.Code, attempt.status)
		}
	}
}

func TestLostAppWorkerKeepsLastSafeTail(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	directory, err := filepath.EvalSymlinks(t.TempDir()) // app rows hold resolved checkouts
	if err != nil {
		t.Fatal(err)
	}
	row := state.AppInstance{NodeID: node, Directory: directory, ProjectKey: "fixture", RunID: network.NewSessionID(), Name: "demo", State: "running", AccountID: "owner", StartedAt: time.Now().Add(-2 * time.Minute).UnixMilli()}
	if ok, err := g.store.ClaimApp(ctx, row, "", false); err != nil || !ok {
		t.Fatalf("claim=%v err=%v", ok, err)
	}
	dir := filepath.Join(g.options.Home, "network", "apps", row.RunID)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(dir, "tail.json"), "{\"text\":\"safe tail\",\"truncated\":false}")
	g.reapAppWorkers(ctx)
	a, err := g.store.LocalAppRun(ctx, row.RunID)
	if err != nil || a.State != "failed" || a.ErrorCode != "worker_lost" {
		t.Fatalf("lost app state=%s code=%s err=%v", a.State, a.ErrorCode, err)
	}
	tail, err := network.ReadAppLog(g.options.Home, row.RunID, 0)
	if err != nil || tail.Text != "safe tail" {
		t.Fatalf("lost app tail unavailable, err=%v", err)
	}
}

func TestStopRecoversAppWhoseWorkerIsGone(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	node, err := g.nodeID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	directory, err := filepath.EvalSymlinks(t.TempDir()) // app rows hold resolved checkouts
	if err != nil {
		t.Fatal(err)
	}
	row := state.AppInstance{NodeID: node, Directory: directory, ProjectKey: "fixture", RunID: network.NewSessionID(), Name: "demo", State: "running", AccountID: "owner", StartedAt: time.Now().UnixMilli()}
	if ok, err := g.store.ClaimApp(ctx, row, "", false); err != nil || !ok {
		t.Fatalf("claim=%v err=%v", ok, err)
	}
	// A worker.json left by a reboot: its PID is alive (reused), its address answers nothing.
	closed, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	address := closed.Addr().String()
	closed.Close()
	dir := filepath.Join(g.options.Home, "network", "apps", row.RunID)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := network.PublishWorkerEndpoint(dir, network.WorkerRecord{ID: row.RunID, PID: os.Getpid(), Address: address, Secret: network.RandomToken()}); err != nil {
		t.Fatal(err)
	}
	if err := g.stopAppsIn(ctx, row.Directory); err != nil {
		t.Fatalf("worktree removal blocked by a dead worker: %v", err)
	}
	a, err := g.store.LocalAppRun(ctx, row.RunID)
	if err != nil || a.State != "failed" || a.ErrorCode != "worker_lost" {
		t.Fatalf("state=%s code=%s err=%v", a.State, a.ErrorCode, err)
	}
	if _, err := os.Stat(filepath.Join(dir, "worker.json")); !os.IsNotExist(err) {
		t.Fatalf("stale worker.json kept: %v", err)
	}
}
