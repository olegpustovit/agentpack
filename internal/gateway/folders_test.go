package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func folderFixture(t *testing.T, root string, paths ...string) string {
	t.Helper()
	dir := filepath.Join(append([]string{root}, paths...)...)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	return dir
}

func folderTestHome(t *testing.T) string {
	t.Helper()
	home := t.TempDir()
	if runtime.GOOS == "windows" {
		t.Setenv("USERPROFILE", home)
	} else {
		t.Setenv("HOME", home)
	}
	return home
}

func TestFolderListing(t *testing.T) {
	home := folderTestHome(t)
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, "viewer@example.com", "browse-folders")
	g.options.Packages = func(context.Context, string) (network.ProjectContents, error) {
		return network.ProjectContents{Packages: []network.ProjectPackage{{Module: "example/pack"}}, MCP: []network.ProjectMCP{{Name: "linear", URL: "https://mcp.linear.app/mcp", Login: "c-2"}}}, nil
	}
	project := folderFixture(t, home, "project")
	folderFixture(t, home, ".hidden")
	if err := os.WriteFile(filepath.Join(home, "notes.txt"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(project, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if gitAvailable() {
		if out, err := exec.Command("git", "init", "-q", "-b", "main", project).CombinedOutput(); err != nil {
			t.Fatalf("git init: %v: %s", err, out)
		}
	}
	linked := os.Symlink(project, filepath.Join(home, "link")) == nil
	handler := g.Handler()
	get := func(path string, authorized bool) *httptest.ResponseRecorder {
		req := httptest.NewRequest("GET", origin.String()+"/api/folders?path="+url.QueryEscape(path), nil)
		if authorized {
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "browse-folders"})
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, req)
		return w
	}
	for _, tc := range []struct {
		path       string
		authorized bool
		status     int
	}{
		{"~/", false, http.StatusUnauthorized},
		{"project", true, http.StatusBadRequest},
		{filepath.Join(home, "missing-private"), true, http.StatusNotFound},
		{filepath.Join(home, "notes.txt"), true, http.StatusNotFound},
	} {
		w := get(tc.path, tc.authorized)
		if w.Code != tc.status || strings.Contains(w.Body.String(), home) {
			t.Errorf("GET %q: got %d %s, want %d without a path", tc.path, w.Code, w.Body.String(), tc.status)
		}
	}
	w := get("~/", true)
	var listing folderListing
	if err := json.Unmarshal(w.Body.Bytes(), &listing); err != nil || w.Code != 200 {
		t.Fatalf("listing: %d %s (%v)", w.Code, w.Body.String(), err)
	}
	if listing.Path != home || listing.Parent != filepath.Dir(home) || listing.Row == nil || listing.Row.Directory != home || len(listing.Row.Packages) != 1 || len(listing.Row.Launches) != 0 {
		t.Fatalf("listing metadata: %+v", listing)
	}
	if !strings.Contains(w.Body.String(), `"login":"c-2"`) {
		t.Fatalf("project MCP login missing: %s", w.Body.String())
	}
	if n := len(listing.Entries); n != 2 && !(linked && n == 3) || !listing.Entries[0].Hidden || listing.Entries[0].Name != ".hidden" {
		t.Fatalf("directory entries: %+v", listing.Entries)
	}
	entry := listing.Entries[len(listing.Entries)-1]
	if entry.Name != "project" || !entry.Pack || entry.Hidden || gitAvailable() && entry.Git != "main" {
		t.Fatalf("project entry: %+v", entry)
	}
	for i := range 1000 {
		folderFixture(t, home, fmt.Sprintf("folder-%04d", i))
	}
	listing, err := g.listFolders(t.Context(), home)
	if err != nil || !listing.Truncated || len(listing.Entries) != 1000 {
		t.Fatalf("bounded listing: %v, %d entries, truncated=%t", err, len(listing.Entries), listing.Truncated)
	}
}

func TestCreateFolder(t *testing.T) {
	root := t.TempDir()
	parent := folderFixture(t, root, "projects")
	g, origin := identityGateway(t, t.TempDir(), nil)
	testBrowserSession(t, g.auth, "member@example.com", "create-folder")
	call := func(parent, name string, authorize func(*http.Request)) *httptest.ResponseRecorder {
		body, err := json.Marshal(map[string]string{"parent": parent, "name": name})
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(http.MethodPost, origin.String()+"/api/folders", strings.NewReader(string(body)))
		r.Header.Set("Origin", origin.String())
		authorize(r)
		w := httptest.NewRecorder()
		g.Handler().ServeHTTP(w, r)
		return w
	}
	browser := func(r *http.Request) {
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "create-folder"})
	}
	if w := call(parent, "new-project", func(*http.Request) {}); w.Code != http.StatusUnauthorized {
		t.Fatalf("unauthed create: %d", w.Code)
	}
	if w := call(parent, "new-project", func(r *http.Request) {
		browser(r)
		r.Header.Set("Origin", "https://other.example")
	}); w.Code != http.StatusForbidden {
		t.Fatalf("cross-origin create: %d", w.Code)
	}
	for _, input := range []struct {
		parent string
		name   string
		want   int
	}{
		{"projects", "new-project", http.StatusBadRequest},
		{parent, "..", http.StatusBadRequest},
		{parent, "../outside", http.StatusBadRequest},
		{parent, `..\outside`, http.StatusBadRequest},
		{parent, "nested/child", http.StatusBadRequest},
		{filepath.Join(parent, "missing"), "new-project", http.StatusNotFound},
	} {
		if w := call(input.parent, input.name, browser); w.Code != input.want || strings.Contains(w.Body.String(), root) {
			t.Errorf("create %q under %q: %d %s", input.name, input.parent, w.Code, w.Body.String())
		}
	}
	if _, err := os.Stat(filepath.Join(root, "outside")); !os.IsNotExist(err) {
		t.Fatal("create changed a path outside the parent", err)
	}
	path := filepath.Join(parent, "new-project")
	w := call(parent, "new-project", browser)
	var created struct {
		Path string `json:"path"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &created); w.Code != http.StatusOK || err != nil || created.Path != path {
		t.Fatalf("create: %d %s (%v)", w.Code, w.Body.String(), err)
	}
	if info, err := os.Stat(path); err != nil || !info.IsDir() {
		t.Fatalf("created path is not a directory: %v", err)
	}
	if w := call(parent, "new-project", browser); w.Code != http.StatusConflict {
		t.Fatalf("duplicate create: %d %s", w.Code, w.Body.String())
	}
	file := filepath.Join(parent, "notes")
	if err := os.WriteFile(file, []byte("keep"), 0600); err != nil {
		t.Fatal(err)
	}
	if w := call(parent, "notes", browser); w.Code != http.StatusConflict {
		t.Fatalf("file collision: %d %s", w.Code, w.Body.String())
	}
	if data, err := os.ReadFile(file); err != nil || string(data) != "keep" {
		t.Fatal("folder creation changed an existing file", err)
	}
}

func TestFoundFoldersUseBoundedDiscoveryAndLiveRecents(t *testing.T) {
	home := folderTestHome(t)
	g, _ := identityGateway(t, folderFixture(t, home, "data"), nil)
	mark := func(marker string, path ...string) string {
		dir := folderFixture(t, home, path...)
		if err := os.WriteFile(filepath.Join(dir, marker), nil, 0600); err != nil {
			t.Fatal(err)
		}
		return dir
	}
	repo := folderFixture(t, home, "projects", "repo")
	if !gitAvailable() {
		t.Skip("git is not installed")
	}
	git(t, repo, "init", "-q")
	mark("agentpack.toml", "projects", "repo", "nested")
	pack := mark("agentpack.toml", "src", "a", "b", "pack")
	mark("agentpack.toml", "src", "a", "b", "pack", "too-deep")
	for _, skipped := range []string{"node_modules", "vendor", ".hidden", "Library", "AppData"} {
		mark("agentpack.toml", "code", skipped, "skip")
	}
	mark("agentpack.toml", "data", "worktrees", "repo", "skip")
	outside := folderFixture(t, t.TempDir(), "repo")
	if err := os.WriteFile(filepath.Join(outside, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	_ = os.Symlink(outside, filepath.Join(home, "linked"))
	rows, err := g.foundFolders(t.Context())
	directories := func(rows []ProjectRow) []string {
		var paths []string
		for _, row := range rows {
			paths = append(paths, row.Directory)
		}
		slices.Sort(paths)
		return paths
	}
	if want := []string{repo, pack}; err != nil || !slices.Equal(directories(rows), want) {
		t.Fatalf("found %v (%v), want %v", directories(rows), err, want)
	}
	if err := remember(g.options.Home, session.SessionInfo{Directory: repo, Harness: "claude", Mode: "default"}); err != nil {
		t.Fatal(err)
	}
	mark("agentpack.toml", "projects", "created-after-scan")
	rows, err = g.foundFolders(t.Context())
	if err != nil || !slices.Equal(directories(rows), []string{pack}) {
		t.Fatalf("cached discovery must still exclude new recents: %v (%v)", directories(rows), err)
	}
}

func TestFoundFoldersReadOriginWithoutCheckoutStatus(t *testing.T) {
	home := folderTestHome(t)
	g, _ := identityGateway(t, folderFixture(t, home, "data"), nil)
	repo := folderFixture(t, home, "projects", "repo")
	if err := os.WriteFile(filepath.Join(repo, "agentpack.toml"), nil, 0600); err != nil {
		t.Fatal(err)
	}
	if !gitAvailable() {
		t.Skip("git is not installed")
	}
	runGit := func(args ...string) {
		t.Helper()
		if out, err := exec.Command("git", append([]string{"-C", repo}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	runGit("init", "-q", "-b", "main")
	runGit("remote", "add", "origin", "https://user:secret@github.com/Octo/Tool.git")
	clone := folderFixture(t, home, "projects", "z-clone")
	git(t, clone, "init", "-q", "-b", "main")
	git(t, clone, "remote", "add", "origin", "git@github.com:octo/tool.git")
	rows, err := g.foundFolders(t.Context())
	if err != nil || len(rows) != 1 || rows[0].Directory != repo || rows[0].Git != nil || rows[0].Key != "github.com/octo/tool" || len(rows[0].Checkouts) != 2 {
		t.Fatalf("found should include only the normalized origin: %+v %v", rows, err)
	}
	// Filesystem traversal may discover the clone before the bytewise first checkout.
	var reversed []network.RecentFolder
	for _, dir := range []string{clone, repo} {
		folder, err := browsableFolder(dir)
		if err != nil {
			t.Fatal(err)
		}
		reversed = append(reversed, folder)
	}
	rows, err = g.browsableRows(t.Context(), reversed, "")
	if err != nil || len(rows) != 1 || rows[0].Directory != repo {
		t.Fatalf("primary checkout depends on discovery order: %+v, %v", rows, err)
	}
	listing, err := g.listFolders(t.Context(), filepath.Dir(repo))
	if err != nil {
		t.Fatal(err)
	}
	if gitAvailable() && !slices.ContainsFunc(listing.Entries, func(entry folderEntry) bool { return entry.Name == "repo" && entry.Git == "main" }) {
		t.Fatalf("opened folder still needs child git: %+v", listing.Entries)
	}
	if err := remember(g.options.Home, session.SessionInfo{Directory: repo, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	if found, err := g.foundFolders(t.Context()); err != nil || len(found) != 0 {
		t.Fatalf("discovery showed a clone of a recent project: %+v, %v", found, err)
	}
	rows, err = g.projects(t.Context(), "")
	if err != nil || len(rows) != 1 || rows[0].ProjectOrigin != "github.com/octo/tool" {
		t.Fatalf("recent checkout should have the same origin: %+v %v", rows, err)
	}
}

func TestBrowserStartsInNewFolder(t *testing.T) {
	home := t.TempDir()
	var g *Gateway
	g, origin := identityGateway(t, home, func(ctx context.Context, info session.SessionInfo, _ string) (string, error) {
		if info.Transport == "acp" {
			return info.ID, nil
		}
		// The terminal worker registers its session before answering the gateway.
		info.ID = "session-terminal"
		info.LastUsed = time.Now().UTC()
		return info.ID, session.UpsertSession(ctx, g.store.DB, info)
	})
	t.Cleanup(g.starting.Wait)
	testBrowserSession(t, g.auth, "viewer@example.com", "browse-start")
	handler := g.Handler()
	call := func(method, path string, input chatStartRequest, actor *session.Actor) *httptest.ResponseRecorder {
		t.Helper()
		body, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(method, origin.String()+path, strings.NewReader(string(body)))
		r.Header.Set("Origin", origin.String())
		r.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "browse-start"})
		if actor != nil {
			r = r.WithContext(session.WithActor(r.Context(), *actor))
		}
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		return w
	}
	unlisted := t.TempDir()
	file := filepath.Join(unlisted, "file")
	if err := os.WriteFile(file, nil, 0600); err != nil {
		t.Fatal(err)
	}
	chat := folderFixture(t, folderTestHome(t), "Documents", "chat")
	terminal := t.TempDir()
	write(t, filepath.Join(chat, "agentpack.toml"), "")
	write(t, filepath.Join(terminal, "agentpack.toml"), "")
	mcp := &session.Actor{Kind: "mcp", User: "viewer@example.com"}
	for i, tc := range []struct {
		dir, transport string
		actor          *session.Actor
		status         int
	}{
		{unlisted, "acp", mcp, 400},
		{unlisted, "terminal", mcp, 400},
		{file, "acp", nil, 400},
		{filepath.Join(unlisted, "missing"), "terminal", nil, 400},
		{"relative", "terminal", nil, 400},
		{chat, "acp", nil, 200},
		{terminal, "terminal", nil, 200},
	} {
		input := chatStartRequest{Transport: tc.transport, Directory: tc.dir, Harness: "claude", Mode: "default"}
		if tc.transport == "acp" {
			input.ID = fmt.Sprintf("session-%032x", i+1)
		}
		w := call("POST", "/api/sessions", input, tc.actor)
		if w.Code != tc.status {
			t.Errorf("%s start in %q: got %d %s, want %d", tc.transport, tc.dir, w.Code, w.Body.String(), tc.status)
		}
	}
	w := call("GET", "/api/projects", chatStartRequest{}, nil)
	var projects []ProjectRow
	if err := json.Unmarshal(w.Body.Bytes(), &projects); err != nil {
		t.Fatalf("projects: %d %s: %v", w.Code, w.Body.String(), err)
	}
	for _, dir := range []string{chat, terminal} {
		if !slices.ContainsFunc(projects, func(row ProjectRow) bool { return row.Available && row.Directory == dir && len(row.Launches) == 1 }) {
			t.Errorf("new launch in %q missing from projects: %+v", dir, projects)
		}
	}
}
