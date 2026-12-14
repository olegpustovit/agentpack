package gateway

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func gitHubBareOrigin(t *testing.T, extraBranches ...string) string {
	t.Helper()
	work := gitRepo(t)
	for _, br := range extraBranches {
		git(t, work, "checkout", "-q", "-b", br, "main")
		if err := os.WriteFile(filepath.Join(work, strings.ReplaceAll(br, "/", "_")+".txt"), []byte(br+"\n"), 0o644); err != nil {
			t.Fatal(err)
		}
		git(t, work, "add", ".")
		git(t, work, "commit", "-q", "-m", "branch "+br)
	}
	git(t, work, "checkout", "-q", "main")
	origin := filepath.Join(t.TempDir(), "origin.git")
	git(t, work, "clone", "--bare", "-q", work, origin)
	return origin
}

func browserRequest(t *testing.T, handler http.Handler, origin, cookie, method, path string, body any) *httptest.ResponseRecorder {
	t.Helper()
	var reader *bytes.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		reader = bytes.NewReader(raw)
	} else {
		reader = bytes.NewReader(nil)
	}
	req := httptest.NewRequest(method, origin+path, reader)
	if method != http.MethodGet && method != http.MethodHead {
		req.Header.Set("Origin", origin)
		req.Header.Set("Content-Type", "application/json")
	}
	if cookie != "" {
		req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: cookie})
	}
	w := httptest.NewRecorder()
	handler.ServeHTTP(w, req)
	return w
}

func TestGitHubValidationAndPeerRoutes(t *testing.T) {
	for _, tc := range []struct {
		owner string
		want  bool
	}{
		{"octo-dev", true},
		{"acme_labs", true},
		{"a", true},
		{"", false},
		{"-bad", false},
		{"../evil", false},
		{"a/b", false},
		{"a.b", false},
		{strings.Repeat("a", 40), false},
	} {
		if got := validGitHubOwner(tc.owner); got != tc.want {
			t.Errorf("validGitHubOwner(%q) = %v, want %v", tc.owner, got, tc.want)
		}
	}
	for _, tc := range []struct {
		name string
		want bool
	}{
		{"agentpack", true},
		{".github", true},
		{"foo.js", true},
		{"my_repo-1", true},
		{"", false},
		{".", false},
		{"..", false},
		{"-flag", false},
		{"a/b", false},
		{strings.Repeat("a", 101), false},
	} {
		if got := validGitHubRepoName(tc.name); got != tc.want {
			t.Errorf("validGitHubRepoName(%q) = %v, want %v", tc.name, got, tc.want)
		}
	}
	for _, tc := range []struct {
		branch string
		want   bool
	}{
		{"main", true},
		{"release/1.4", true},
		{"feat/user_auth-2", true},
		{"", false},
		{"-b", false},
		{"/main", false},
		{"main/", false},
		{"a..b", false},
		{"a//b", false},
		{"a@{0}", false},
		{"foo.lock", false},
		{"a/.b", false},
		{"a b", false},
		{"a~1", false},
		{"@", false},
	} {
		if got := validGitBranch(tc.branch); got != tc.want {
			t.Errorf("validGitBranch(%q) = %v, want %v", tc.branch, got, tc.want)
		}
	}
	if !peerRoute(http.MethodGet, "/api/github/checkout") {
		t.Error("GET /api/github/checkout must be peer-routable")
	}
	for _, path := range []string{"/api/github/accounts", "/api/github/repos", "/api/github/branches"} {
		if peerRoute(http.MethodGet, path) {
			t.Errorf("GET %s should stay local to the gateway", path)
		}
	}
}

func TestGitHubReadRoutesAndCaching(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	g, origin := identityGateway(t, t.TempDir(), nil)
	now := time.Date(2026, 12, 2, 12, 0, 0, 0, time.UTC)
	g.clock = func() time.Time { return now }

	const secretToken = "ghp_superSecretTokenValue1234567890"
	var orgCalls, repoCalls atomic.Int32
	var failOrgs atomic.Bool

	fakeGH := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+secretToken {
			w.WriteHeader(http.StatusUnauthorized)
			_, _ = w.Write([]byte(`{"message":"Bad credentials"}`))
			return
		}
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/user/orgs":
			orgCalls.Add(1)
			if failOrgs.Load() {
				w.WriteHeader(http.StatusForbidden)
				_, _ = w.Write([]byte(`{"message":"missing org scope"}`))
				return
			}
			_ = json.NewEncoder(w).Encode([]map[string]string{{"login": "acme-labs"}, {"login": "octo-dev"}})
		case "/user/repos":
			repoCalls.Add(1)
			page := r.URL.Query().Get("page")
			if page == "" || page == "1" {
				w.Header().Set("Link", `<https://api.github.com/user/repos?page=2>; rel="next"`)
				_ = json.NewEncoder(w).Encode([]map[string]any{
					{
						"name": "agentpack", "owner": map[string]string{"login": "octo-dev"},
						"private": true, "default_branch": "dev",
						"clone_url": "https://github.com/octo-dev/agentpack.git",
						"pushed_at": "2026-12-02T11:00:00Z",
					},
					{
						"name": "gateway", "owner": map[string]string{"login": "acme-labs"},
						"private": false, "default_branch": "main",
						"clone_url": "https://github.com/acme-labs/gateway.git",
						"pushed_at": "2026-12-01T10:00:00Z",
					},
				})
				return
			}
			_ = json.NewEncoder(w).Encode([]map[string]any{
				{
					"name": "billing", "owner": map[string]string{"login": "acme-labs"},
					"private": true, "default_branch": "main",
					"clone_url": "https://github.com/acme-labs/billing.git",
					"pushed_at": "2026-11-30T09:00:00Z",
				},
			})
		case "/repos/octo-dev/agentpack":
			_ = json.NewEncoder(w).Encode(map[string]string{"default_branch": "dev"})
		case "/repos/octo-dev/agentpack/branches":
			_ = json.NewEncoder(w).Encode([]map[string]string{{"name": "main"}, {"name": "dev"}, {"name": "release/1.4"}})
		case "/repos/octo-dev/missing":
			w.WriteHeader(http.StatusNotFound)
			_, _ = w.Write([]byte(`{"message":"Not Found"}`))
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	t.Cleanup(fakeGH.Close)
	g.gitHubAPIBase = fakeGH.URL

	ctx := t.Context()
	ghIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "Personal", Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken(secretToken), GHLogin: "octo-dev"})
	if err != nil {
		t.Fatal(err)
	}
	noTokenIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "SSH only", Name: "SSH", Email: "ssh@example.com"}, native.GitIdentitySecret{})
	if err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-cookie")
	testBrowserSession(t, g.auth, "member@example.com", "member-cookie")
	handler := g.Handler()

	// 1. Accounts: only identities with a GitHub token, with login + orgs, cached 10 min.
	w := browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/accounts", nil)
	if w.Code != http.StatusOK {
		t.Fatalf("accounts: %d %s", w.Code, w.Body.String())
	}
	var accts struct {
		Accounts []gitHubAccountInfo `json:"accounts"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &accts); err != nil {
		t.Fatal(err)
	}
	if len(accts.Accounts) != 1 || accts.Accounts[0].ID != ghIdent.ID || accts.Accounts[0].Login != "octo-dev" || accts.Accounts[0].Name != "Personal" {
		t.Fatalf("accounts = %+v", accts.Accounts)
	}
	if !slices.Equal(accts.Accounts[0].Owners, []string{"octo-dev", "acme-labs"}) {
		t.Fatalf("owners = %v", accts.Accounts[0].Owners)
	}
	now = now.Add(9 * time.Minute)
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/accounts", nil)
	if w.Code != http.StatusOK || orgCalls.Load() != 1 {
		t.Fatalf("expected cached owners (calls=%d): %d", orgCalls.Load(), w.Code)
	}
	// After 10 min expiry, an org lookup error falls back to [login] without failing accounts.
	now = now.Add(2 * time.Minute)
	failOrgs.Store(true)
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/accounts", nil)
	if w.Code != http.StatusOK || orgCalls.Load() != 2 {
		t.Fatalf("expected org refresh (calls=%d): %d", orgCalls.Load(), w.Code)
	}
	if err := json.Unmarshal(w.Body.Bytes(), &accts); err != nil || !slices.Equal(accts.Accounts[0].Owners, []string{"octo-dev"}) {
		t.Fatalf("fallback owners = %+v (%v)", accts.Accounts, err)
	}
	// Other user sees none of owner's identities.
	w = browserRequest(t, handler, origin.String(), "member-cookie", http.MethodGet, "/api/github/accounts", nil)
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &accts) != nil || len(accts.Accounts) != 0 {
		t.Fatalf("member should see no accounts, got %d %+v", w.Code, accts.Accounts)
	}

	// 2. Repos: paging, search q, 1 min cache per account+q.
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/repos?account="+ghIdent.ID, nil)
	if w.Code != http.StatusOK {
		t.Fatalf("repos page 1: %d %s", w.Code, w.Body.String())
	}
	var repos gitHubReposResponse
	if err := json.Unmarshal(w.Body.Bytes(), &repos); err != nil {
		t.Fatal(err)
	}
	if len(repos.Repos) != 2 || repos.Repos[0].Name != "agentpack" || !repos.Repos[0].Private || repos.Next != "2" {
		t.Fatalf("repos page 1 = %+v", repos)
	}
	now = now.Add(30 * time.Second)
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/repos?account="+ghIdent.ID, nil)
	if w.Code != http.StatusOK || repoCalls.Load() != 1 {
		t.Fatalf("expected cached repos (calls=%d): %d", repoCalls.Load(), w.Code)
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/repos?account="+ghIdent.ID+"&cursor=2", nil)
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &repos) != nil || len(repos.Repos) != 1 || repos.Repos[0].Name != "billing" || repos.Next != "" {
		t.Fatalf("repos page 2 = %d %+v", w.Code, repos)
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/repos?account="+ghIdent.ID+"&q=BILL", nil)
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &repos) != nil || len(repos.Repos) != 1 || repos.Repos[0].Owner != "acme-labs" || repos.Repos[0].Name != "billing" {
		t.Fatalf("repos search = %d %+v", w.Code, repos)
	}
	beforeExpiry := repoCalls.Load()
	now = now.Add(61 * time.Second)
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/repos?account="+ghIdent.ID, nil)
	if w.Code != http.StatusOK || repoCalls.Load() != beforeExpiry+1 {
		t.Fatalf("expected cache expiry (calls=%d, before=%d): %d", repoCalls.Load(), beforeExpiry, w.Code)
	}

	// 3. Branches: default_branch first.
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/branches?account="+ghIdent.ID+"&owner=octo-dev&name=agentpack", nil)
	if w.Code != http.StatusOK {
		t.Fatalf("branches: %d %s", w.Code, w.Body.String())
	}
	var branches gitHubBranchesResponse
	if err := json.Unmarshal(w.Body.Bytes(), &branches); err != nil {
		t.Fatal(err)
	}
	if branches.DefaultBranch != "dev" || len(branches.Branches) != 3 || branches.Branches[0] != "dev" {
		t.Fatalf("branches = %+v", branches)
	}

	// 4. Auth and validation refusals.
	for _, tc := range []struct {
		name, cookie, path string
		wantStatus         int
	}{
		{"unauthenticated accounts", "", "/api/github/accounts", http.StatusUnauthorized},
		{"unauthenticated repos", "", "/api/github/repos?account=" + ghIdent.ID, http.StatusUnauthorized},
		{"unauthenticated branches", "", "/api/github/branches?account=" + ghIdent.ID + "&owner=octo-dev&name=agentpack", http.StatusUnauthorized},
		{"unauthenticated checkout", "", "/api/github/checkout?owner=octo-dev&name=agentpack", http.StatusUnauthorized},
		{"other account repos", "member-cookie", "/api/github/repos?account=" + ghIdent.ID, http.StatusNotFound},
		{"other account branches", "member-cookie", "/api/github/branches?account=" + ghIdent.ID + "&owner=octo-dev&name=agentpack", http.StatusNotFound},
		{"identity without token", "owner-cookie", "/api/github/repos?account=" + noTokenIdent.ID, http.StatusBadRequest},
		{"missing account param", "owner-cookie", "/api/github/repos", http.StatusBadRequest},
		{"invalid cursor", "owner-cookie", "/api/github/repos?account=" + ghIdent.ID + "&cursor=abc", http.StatusBadRequest},
		{"invalid owner branches", "owner-cookie", "/api/github/branches?account=" + ghIdent.ID + "&owner=../x&name=agentpack", http.StatusBadRequest},
		{"invalid repo branches", "owner-cookie", "/api/github/branches?account=" + ghIdent.ID + "&owner=octo-dev&name=-flag", http.StatusBadRequest},
		{"missing repo 404", "owner-cookie", "/api/github/branches?account=" + ghIdent.ID + "&owner=octo-dev&name=missing", http.StatusNotFound},
		{"invalid checkout owner", "owner-cookie", "/api/github/checkout?owner=-bad&name=app", http.StatusBadRequest},
		{"invalid checkout name", "owner-cookie", "/api/github/checkout?owner=octo-dev&name=..", http.StatusBadRequest},
	} {
		t.Run(tc.name, func(t *testing.T) {
			resp := browserRequest(t, handler, origin.String(), tc.cookie, http.MethodGet, tc.path, nil)
			if resp.Code != tc.wantStatus {
				t.Fatalf("%s: got %d (%s), want %d", tc.path, resp.Code, strings.TrimSpace(resp.Body.String()), tc.wantStatus)
			}
		})
	}
}

func TestGitHubCheckoutCloneSuffixAndReuse(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	home := t.TempDir()
	var started []session.SessionInfo
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		started = append(started, info)
		return info.ID, nil
	})

	bareOrigin := gitHubBareOrigin(t, "dev", "feature/login")
	g.gitHubCloneURL = func(_, _ string) string { return bareOrigin }

	const secretToken = "ghp_cloneTokenSecret9876543210abcdef"
	ctx := t.Context()
	ghIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "Personal", Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken(secretToken), GHLogin: "octo-dev"})
	if err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-cookie")
	handler := g.Handler()
	projects := projectsRoot(home)

	// 1. Checkout preview before anything exists: projects/demo, reuse=false.
	w := browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/checkout?owner=octo-dev&name=demo", nil)
	var chk gitHubCheckoutResponse
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &chk) != nil {
		t.Fatalf("checkout preview: %d %s", w.Code, w.Body.String())
	}
	wantFirst := filepath.Join(projects, "demo")
	if chk.Path != wantFirst || chk.Reuse {
		t.Fatalf("initial checkout = %+v, want path=%q reuse=false", chk, wantFirst)
	}

	// 2. Suffixing when projects/demo is already occupied by a non-matching directory.
	if err := os.MkdirAll(wantFirst, 0o700); err != nil {
		t.Fatal(err)
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/checkout?owner=octo-dev&name=demo", nil)
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &chk) != nil {
		t.Fatalf("suffixed checkout: %d %s", w.Code, w.Body.String())
	}
	wantSuffixed := filepath.Join(projects, "demo-2")
	if chk.Path != wantSuffixed || chk.Reuse {
		t.Fatalf("suffixed checkout = %+v, want path=%q reuse=false", chk, wantSuffixed)
	}

	// 3. POST /api/sessions clones into demo-2, checks out "dev", never writes token to .git/config.
	chatID := "session-" + network.RandomToken()[:32]
	startBody := map[string]any{
		"id":        chatID,
		"harness":   "claude",
		"transport": "acp",
		"github": map[string]string{
			"account": ghIdent.ID,
			"owner":   "octo-dev",
			"name":    "demo",
			"branch":  "dev",
		},
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", startBody)
	if w.Code != http.StatusOK {
		t.Fatalf("start clone session: %d %s", w.Code, w.Body.String())
	}
	g.starting.Wait()
	var provisional session.SessionInfo
	// The project is known before the clone, so the chat never lists under "Unknown project".
	if err := json.Unmarshal(w.Body.Bytes(), &provisional); err != nil || provisional.ID != chatID || provisional.ConversationState != "starting" || provisional.ProjectKey != "github.com/octo-dev/demo" {
		t.Fatalf("start response: %s (%v)", w.Body, err)
	}
	created, err := session.StoredSession(ctx, g.store.Reader, chatID)
	if err != nil {
		t.Fatal(err)
	}
	realSuffixed, _ := filepath.EvalSymlinks(wantSuffixed)
	realCreated, _ := filepath.EvalSymlinks(created.Directory)
	if realCreated != realSuffixed {
		t.Fatalf("session directory = %q, want %q", realCreated, realSuffixed)
	}
	if branch, err := network.GitLine(ctx, created.Directory, "symbolic-ref", "--short", "HEAD"); err != nil || branch != "dev" {
		t.Fatalf("cloned branch = %q (%v), want dev", branch, err)
	}
	gitConfig, err := os.ReadFile(filepath.Join(created.Directory, ".git", "config"))
	if err != nil {
		t.Fatal(err)
	}
	encodedToken := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + secretToken))
	if strings.Contains(string(gitConfig), secretToken) || strings.Contains(string(gitConfig), encodedToken) || strings.Contains(strings.ToLower(string(gitConfig)), "extraheader") {
		t.Fatalf(".git/config leaked token or extraHeader:\n%s", gitConfig)
	}

	// 4. Checkout preview now reports reuse=true for demo-2.
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodGet, "/api/github/checkout?owner=octo-dev&name=demo", nil)
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &chk) != nil {
		t.Fatalf("reuse checkout: %d %s", w.Code, w.Body.String())
	}
	realChk, _ := filepath.EvalSymlinks(chk.Path)
	if !chk.Reuse || realChk != realSuffixed {
		t.Fatalf("reuse checkout = %+v, want reuse=true path=%q", chk, realSuffixed)
	}

	// 5. Reusing demo-2 on its current branch ("dev") without a worktree succeeds.
	dirtyPath := filepath.Join(created.Directory, "dirty.txt")
	if err := os.WriteFile(dirtyPath, []byte("uncommitted\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", map[string]any{
		"id":        "session-" + network.RandomToken()[:32],
		"harness":   "claude",
		"transport": "acp",
		"github": map[string]string{
			"account": ghIdent.ID,
			"owner":   "octo-dev",
			"name":    "demo",
			"branch":  "dev",
		},
	})
	if w.Code != http.StatusOK {
		t.Fatalf("reuse same branch: %d %s", w.Code, w.Body.String())
	}
	g.starting.Wait()

	// 6. Reusing demo-2 on another branch starts in a new worktree by itself: it fetches origin/feature/login,
	// cuts the worktree at that commit, and leaves the main folder's branch and dirty file untouched.
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", map[string]any{
		"id":        "session-" + network.RandomToken()[:32],
		"harness":   "claude",
		"transport": "acp",
		"github": map[string]string{
			"account": ghIdent.ID,
			"owner":   "octo-dev",
			"name":    "demo",
			"branch":  "feature/login",
		},
	})
	if w.Code != http.StatusOK {
		t.Fatalf("reuse different branch: %d %s", w.Code, w.Body.String())
	}
	g.starting.Wait()
	if len(started) != 3 {
		t.Fatalf("expected 3 started sessions, got %d", len(started))
	}
	wtDir := started[2].Directory
	if !insideWorktrees(home, wtDir) {
		t.Fatalf("worktree start directory %q is not inside worktreesRoot", wtDir)
	}
	wantHead, err := network.GitLine(ctx, bareOrigin, "rev-parse", "refs/heads/feature/login")
	if err != nil {
		t.Fatal(err)
	}
	gotHead, err := network.GitLine(ctx, wtDir, "rev-parse", "HEAD")
	if err != nil || gotHead != wantHead {
		t.Fatalf("worktree HEAD = %q (%v), want origin/feature/login (%q)", gotHead, err, wantHead)
	}
	if branch, err := network.GitLine(ctx, created.Directory, "symbolic-ref", "--short", "HEAD"); err != nil || branch != "dev" {
		t.Fatalf("main branch = %q (%v), want dev untouched", branch, err)
	}
	if gotDirty, err := os.ReadFile(dirtyPath); err != nil || string(gotDirty) != "uncommitted\n" {
		t.Fatalf("dirty file changed: %q (%v)", gotDirty, err)
	}
	if _, err := os.Stat(filepath.Join(projects, "demo-3")); !os.IsNotExist(err) {
		t.Fatalf("reuse should not have created demo-3")
	}
}

func TestGitHubStartAddsPackagesBeforeTheAgent(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	home := t.TempDir()
	var steps []string
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		steps = append(steps, "start "+info.Directory)
		return info.ID, nil
	})
	g.options.Install = func(_ context.Context, directory, spec string, restart bool, _ string) error {
		steps = append(steps, fmt.Sprintf("install %s %s %v", spec, filepath.Clean(directory), restart))
		return nil
	}
	g.options.InstallMCP = func(_ context.Context, directory string, server mcp.ServerInput, restart bool) error {
		steps = append(steps, fmt.Sprintf("mcp %s %s %v", server.Name, filepath.Clean(directory), restart))
		return nil
	}
	// A plugin server the picked package brings reuses the saved login; one the clone already had is left alone.
	const linear = "https://mcp.linear.app/mcp"
	g.options.Packages = func(context.Context, string) (network.ProjectContents, error) {
		contents := network.ProjectContents{MCP: []network.ProjectMCP{{Name: "old", Source: "plugin", Module: "github.com/acme/old", URL: linear}}}
		if len(steps) > 0 {
			contents.MCP = append(contents.MCP, network.ProjectMCP{Name: "linear", Source: "plugin", Module: "github.com/acme/linear", URL: linear})
		}
		return contents, nil
	}
	g.options.SaveProject = func(_ context.Context, input ProjectSettingsInput) error {
		for name, login := range input.PluginLogins {
			steps = append(steps, fmt.Sprintf("login %s %s %s %s", name, login.Module, login.URL, login.Credential))
		}
		return nil
	}
	credential, err := newStaticMCPCredential(testBrowserEmail, mcp.CredentialHeader, linear, "", native.NewMCPEnvironment(map[string]string{"Authorization": "Bearer x"}))
	if err != nil {
		t.Fatal(err)
	}
	login, err := g.saveMCPCredential(t.Context(), credential)
	if err != nil {
		t.Fatal(err)
	}
	bareOrigin := gitHubBareOrigin(t)
	g.gitHubCloneURL = func(_, _ string) string { return bareOrigin }
	ghIdent, err := g.CreateGitIdentity(t.Context(), testBrowserEmail, GitIdentityInput{Label: "Personal", Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken("ghp_packagesToken1234567890abcdef"), GHLogin: "octo-dev"})
	if err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-cookie")
	handler := g.Handler()

	w := browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", map[string]any{
		"harness": "claude", "transport": "acp", "directory": home, "packages": []string{"octo/skills"},
	})
	if w.Code != http.StatusBadRequest {
		t.Fatalf("packages without a clone: %d %s", w.Code, w.Body.String())
	}
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", map[string]any{
		"id": "session-" + network.RandomToken()[:32], "harness": "claude", "transport": "acp",
		"github":      map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo"},
		"packages":    []string{"octo/skills"},
		"mcp_servers": []map[string]string{{"name": "docs", "url": "https://docs.example.com/mcp"}},
	})
	if w.Code != http.StatusOK {
		t.Fatalf("start: %d %s", w.Code, w.Body.String())
	}
	g.starting.Wait()
	clone, _ := filepath.EvalSymlinks(filepath.Join(projectsRoot(home), "demo"))
	want := []string{"install octo/skills " + clone + " false", "mcp docs " + clone + " false", "login linear github.com/acme/linear " + linear + " " + login, "start " + clone}
	if !slices.Equal(steps, want) {
		t.Fatalf("steps = %q, want %q", steps, want)
	}
}

func TestGitHubSessionStartRefusals(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	g, origin := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	ghIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "Personal", Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken("ghp_refusalToken1234567890abcdef"), GHLogin: "octo-dev"})
	if err != nil {
		t.Fatal(err)
	}
	noTokenIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "Local", Name: "Local", Email: "local@example.com"}, native.GitIdentitySecret{})
	if err != nil {
		t.Fatal(err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-cookie")
	testBrowserSession(t, g.auth, "other@example.com", "other-cookie")
	handler := g.Handler()

	for _, tc := range []struct {
		name, cookie string
		body         map[string]any
		wantStatus   int
	}{
		{
			name: "other account identity refused", cookie: "other-cookie",
			body:       map[string]any{"harness": "claude", "transport": "acp", "github": map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo"}},
			wantStatus: http.StatusNotFound,
		},
		{
			name: "identity without token refused", cookie: "owner-cookie",
			body:       map[string]any{"harness": "claude", "transport": "acp", "github": map[string]string{"account": noTokenIdent.ID, "owner": "octo-dev", "name": "demo"}},
			wantStatus: http.StatusBadRequest,
		},
		{
			name: "invalid owner refused", cookie: "owner-cookie",
			body:       map[string]any{"harness": "claude", "transport": "acp", "github": map[string]string{"account": ghIdent.ID, "owner": "-flag", "name": "demo"}},
			wantStatus: http.StatusBadRequest,
		},
		{
			name: "invalid branch refused", cookie: "owner-cookie",
			body:       map[string]any{"harness": "claude", "transport": "acp", "github": map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo", "branch": "--upload-pack=evil"}},
			wantStatus: http.StatusBadRequest,
		},
		{
			name: "shell transport refused", cookie: "owner-cookie",
			body:       map[string]any{"harness": "claude", "transport": "shell", "github": map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo"}},
			wantStatus: http.StatusBadRequest,
		},
		{
			name: "resume with github refused", cookie: "owner-cookie",
			body:       map[string]any{"harness": "claude", "transport": "acp", "resume": "native-1", "github": map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo"}},
			wantStatus: http.StatusBadRequest,
		},
		{
			name: "unauthenticated refused", cookie: "",
			body:       map[string]any{"harness": "claude", "transport": "acp", "github": map[string]string{"account": ghIdent.ID, "owner": "octo-dev", "name": "demo"}},
			wantStatus: http.StatusUnauthorized,
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			resp := browserRequest(t, handler, origin.String(), tc.cookie, http.MethodPost, "/api/sessions", tc.body)
			if resp.Code != tc.wantStatus {
				t.Fatalf("got %d (%s), want %d", resp.Code, strings.TrimSpace(resp.Body.String()), tc.wantStatus)
			}
		})
	}
}

func TestGitHubClonePassesHeaderAndRedactsTokenOnFailure(t *testing.T) {
	checkGitHubCloneDelivery(t, nil)
}

func checkGitHubCloneDelivery(t *testing.T, prepare func(*Gateway)) {
	t.Helper()
	t.Setenv("HOME", t.TempDir())
	home := t.TempDir()
	launched := make(chan session.SessionInfo, 1)
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) {
		launched <- info
		return info.ID, nil
	})
	logs, err := obs.Open(home, obs.StoreOptions{Metadata: obs.BuildMetadata("test", "node-1", "gateway", state.SchemaVersion())})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = logs.Close() })
	g.logs = logs
	if prepare != nil {
		prepare(g)
	}

	const secretToken = "ghp_headerCheckToken1234567890abcdef"
	encodedToken := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + secretToken))
	wantAuth := "Basic " + encodedToken
	var sawAuth atomic.Bool
	var requests atomic.Int32
	cloneGate := make(chan struct{})
	released := false
	defer func() {
		if !released {
			close(cloneGate)
		}
	}()

	fakeGitHTTP := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		requests.Add(1)
		if r.Header.Get("Authorization") == wantAuth {
			sawAuth.Store(true)
		}
		<-cloneGate
		w.WriteHeader(http.StatusForbidden)
		_, _ = fmt.Fprintf(w, "denied for %s and %s", secretToken, encodedToken)
	}))
	t.Cleanup(fakeGitHTTP.Close)

	g.gitHubCloneURL = func(owner, name string) string {
		return fmt.Sprintf("%s/%s/%s.git", fakeGitHTTP.URL, owner, name)
	}

	ctx := t.Context()
	ghIdent, err := g.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Label: "Work", Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHToken: native.NewGitHubToken(secretToken), GHLogin: "octo-dev"})
	if err != nil {
		t.Fatal(err)
	}
	if row, err := g.store.Credentials().GitIdentityMetadata(ctx, testBrowserEmail, ghIdent.ID); err != nil || row.Sealed != (prepare != nil) {
		t.Fatal("clone fixture was stored in the wrong credential format", err)
	}
	testBrowserSession(t, g.auth, testBrowserEmail, "owner-cookie")

	id := "session-" + network.RandomToken()[:32]
	image := []byte("first attachment")
	start := chatStartRequest{ID: id, Harness: "claude", Transport: "acp", FirstMessage: "keep this",
		FirstImages: []network.FirstPromptImage{{Name: "attachment.png", Data: image}},
		GitHub:      &gitHubSessionStart{Account: ghIdent.ID, Owner: "octo-dev", Name: "private-repo"}}
	handler := g.Handler()
	response := make(chan *httptest.ResponseRecorder, 1)
	go func() {
		response <- browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions", start)
	}()
	var w *httptest.ResponseRecorder
	select {
	case w = <-response:
	case <-time.After(time.Second):
		t.Fatal("start waited for the clone")
	}
	var provisional session.SessionInfo
	if err := json.Unmarshal(w.Body.Bytes(), &provisional); w.Code != http.StatusOK || err != nil || provisional.ID != id || provisional.ConversationState != "starting" {
		t.Fatalf("start response: %d %s (%v)", w.Code, w.Body, err)
	}
	if seen, err := network.StoredPromptID(ctx, g.store, id, clientSessionToken(id)); err != nil || !seen {
		t.Fatalf("first prompt was not queued: %t %v", seen, err)
	}
	blobDir, err := sessionBlobDir(home, id)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := network.ReadSessionBlob(blobDir, fmt.Sprintf("%x", sha256.Sum256(image))); err != nil || !bytes.Equal(got, image) {
		t.Fatalf("first image was not stored: %q %v", got, err)
	}
	close(cloneGate)
	released = true
	g.starting.Wait()
	if !sawAuth.Load() {
		t.Fatal("git clone did not send one-shot Authorization header with token")
	}
	failed, err := session.StoredSession(ctx, g.store.Reader, id)
	if err != nil || failed.EndedAt.IsZero() || failed.Directory != "" {
		t.Fatalf("failed clone row: %+v %v", failed, err)
	}
	var trace, notice string
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT body, json_extract(body, '$.payload.trace_id') FROM conversation_events WHERE session_id=? AND kind='notice' AND json_extract(body, '$.payload.code')=?", id, startPreparationFailed).Scan(&notice, &trace); err != nil || len(trace) != 32 {
		t.Fatalf("failed clone notice: %s (%q) %v", notice, trace, err)
	}
	if strings.Contains(notice, secretToken) || strings.Contains(notice, encodedToken) {
		t.Fatalf("error notice leaked token: %s", notice)
	}
	bare := gitHubBareOrigin(t)
	g.gitHubCloneURL = func(_, _ string) string { return bare }
	w = browserRequest(t, handler, origin.String(), "owner-cookie", http.MethodPost, "/api/sessions?retry_start="+trace, map[string]string{"id": id})
	if err := json.Unmarshal(w.Body.Bytes(), &provisional); w.Code != http.StatusOK || err != nil || provisional.ID != id || provisional.ConversationState != "starting" {
		t.Fatalf("retry start response: %d %s (%v)", w.Code, w.Body, err)
	}
	g.starting.Wait()
	select {
	case info := <-launched:
		if info.ID != id || info.Directory == "" {
			t.Fatalf("retried into %+v", info)
		}
	default:
		t.Fatal("retry did not launch the agent")
	}
	var queued int
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM conversation_events WHERE session_id=? AND kind='queued_prompt'", id).Scan(&queued); err != nil || queued != 1 {
		t.Fatalf("retry changed the first prompt: %d %v", queued, err)
	}
	if err := g.logs.Flush(ctx); err != nil {
		t.Fatal(err)
	}
	var sawLog bool
	_ = filepath.WalkDir(filepath.Join(home, "logs"), func(path string, d fs.DirEntry, err error) error {
		if err != nil || d.IsDir() {
			return nil
		}
		data, readErr := os.ReadFile(path)
		if readErr != nil {
			return readErr
		}
		sawLog = true
		if strings.Contains(string(data), secretToken) || strings.Contains(string(data), encodedToken) {
			t.Fatalf("diagnostic log %s leaked token", path)
		}
		return nil
	})
	if !sawLog {
		t.Fatal("expected diagnostic log file to record the clone failure")
	}
	sawAuth.Store(false)
	before := requests.Load()
	remote := fakeGitHTTP.URL + "/octo-dev/private-repo.git"
	err = network.RunGitHub(ctx, gitSlowTimeout, home, native.NewGitHubToken(secretToken), remote, "http://different.invalid/", "ls-remote", "--", remote)
	if err == nil || requests.Load() == before || sawAuth.Load() {
		t.Fatal("mismatched host must receive a request without the account token")
	}
}
