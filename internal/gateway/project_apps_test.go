package gateway

import (
	"encoding/base64"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestProjectAppsOwnerAndVaultBoundary(t *testing.T) {
	checkProjectAppsOwnerAndVaultBoundary(t, nil)
}

func checkProjectAppsOwnerAndVaultBoundary(t *testing.T, setup func(*Gateway)) {
	t.Helper()
	g, origin := identityGateway(t, t.TempDir(), nil)
	if setup != nil {
		setup(g)
	}
	if _, err := g.store.DB.Exec("UPDATE users SET incarnation = ? WHERE email=?", "fixture-owner", testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	owner, other := "owner-session", "other-session"
	testBrowserSession(t, g.auth, testBrowserEmail, owner)
	testBrowserSession(t, g.auth, "other@example.com", other)
	h := g.Handler()
	checkout := gitRepo(t)
	directory := "?directory=" + url.QueryEscape(checkout)
	if r := browserRequest(t, h, origin.String(), other, http.MethodGet, projectartifacts.AppsPath+directory, nil); r.Code != 404 {
		t.Fatalf("non-owner app list status=%d", r.Code)
	}
	const gitToken = "fixture-github-app-token"
	app := map[string]any{"run": "echo demo"}
	define := map[string]any{"directory": checkout, "app": app}
	foreign, err := g.CreateGitIdentity(t.Context(), "other@example.com", GitIdentityInput{Name: "Other", Email: "other@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken(gitToken)})
	if err != nil {
		t.Fatal(err)
	}
	app["git_identity"] = foreign.ID
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, projectartifacts.AppsPath+"/demo", define); r.Code != 409 {
		t.Fatalf("another account's Git identity: status=%d", r.Code)
	}
	mine, err := g.CreateGitIdentity(t.Context(), testBrowserEmail, GitIdentityInput{Name: "App", Email: testBrowserEmail, Key: "create"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken(gitToken)})
	if err != nil {
		t.Fatal(err)
	}
	app["git_identity"] = mine.ID
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, projectartifacts.AppsPath+"/demo", define); r.Code != 200 {
		t.Fatalf("define status=%d body=%s", r.Code, r.Body.String())
	}
	secret := map[string]any{"directory": checkout, "entry": map[string]any{"secret": true}}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, projectartifacts.AppEnvPath+"/GH_TOKEN", secret); r.Code != 200 {
		t.Fatalf("declare GitHub token status=%d", r.Code)
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, projectartifacts.AppEnvPath+"/TOKEN", secret); r.Code != 200 || !strings.Contains(r.Body.String(), "next") {
		t.Fatalf("declare status=%d body=%s", r.Code, r.Body.String())
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPost, projectartifacts.AppsPath+"/demo/start", map[string]any{"directory": checkout}); r.Code != 409 {
		t.Fatalf("unbound start status=%d", r.Code)
	}
	value := "fixture-vault-value"
	credential, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialEnv, "", "demo", native.NewMCPEnvironment(map[string]string{"TOKEN": value}))
	if err != nil {
		t.Fatal(err)
	}
	id, err := g.saveMCPCredential(t.Context(), credential)
	if err != nil {
		t.Fatal(err)
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodPut, projectartifacts.AppEnvPath+"/TOKEN/binding", map[string]any{"directory": checkout, "credential_id": id}); r.Code != 200 || strings.Contains(r.Body.String(), value) {
		t.Fatalf("bind status=%d", r.Code)
	}
	if r := browserRequest(t, h, origin.String(), owner, http.MethodGet, projectartifacts.AppsPath+directory, nil); r.Code != 200 || !strings.Contains(r.Body.String(), "\"bound\":true") || strings.Contains(r.Body.String(), value) || strings.Contains(r.Body.String(), gitToken) {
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
	key, root, _, err := projectartifacts.PackIdentity(ctx, g.store, checkout)
	if err != nil {
		t.Fatal(err)
	}
	run := network.NewSessionID()
	row := state.AppInstance{NodeID: node, Directory: root, ProjectKey: key, RunID: run, Name: "demo", State: "starting", AccountID: accountID}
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
		token, identity string
		status          int
	}{{"wrong", mine.ID, 404}, {worker.Secret, foreign.ID, 409}, {worker.Secret, mine.ID, 200}} {
		path := strings.Replace(network.AppEnvironmentPath, "{run}", run, 1) + "?git_identity=" + url.QueryEscape(attempt.identity)
		req := httptest.NewRequest(http.MethodGet, origin.String()+path, nil)
		req.Header.Set("Authorization", "Bearer "+g.local.Secret)
		req.Header.Set("Idempotency-Key", attempt.token)
		response := httptest.NewRecorder()
		h.ServeHTTP(response, req)
		if response.Code != attempt.status {
			t.Fatalf("worker env status=%d, want %d", response.Code, attempt.status)
		}
		if attempt.status != 200 {
			if strings.Contains(response.Body.String(), value) || strings.Contains(response.Body.String(), gitToken) {
				t.Fatal("worker env returned credentials for a mismatched worker or identity")
			}
			continue
		}
		var env map[string]string
		if err := json.Unmarshal(response.Body.Bytes(), &env); err != nil {
			t.Fatal("invalid worker environment response")
		}
		basic := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + gitToken))
		if env["TOKEN"] != value || env["GH_TOKEN"] != gitToken || env["GITHUB_TOKEN"] != gitToken ||
			env["GIT_CONFIG_KEY_1"] != "http.https://github.com/.extraHeader" || env["GIT_CONFIG_VALUE_1"] != "Authorization: Basic "+basic {
			t.Fatal("worker env is missing the bound credentials")
		}
		keys, err := filepath.Glob(filepath.Join(g.options.Home, "git-identities", mine.ID, "*", "id_ed25519"))
		if err != nil || len(keys) != 1 || !strings.Contains(env["GIT_SSH_COMMAND"], keys[0]) {
			t.Fatal("worker env does not use the bound SSH key")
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
	g.projectsService().ReapAppWorkers(ctx)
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
	if err := g.projectsService().StopAppsIn(ctx, row.Directory); err != nil {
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
