package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func projectsHome(t *testing.T) string {
	t.Helper()
	home, err := filepath.EvalSymlinks(t.TempDir()) // git reports resolved paths (macOS /var is a symlink)
	if err != nil {
		t.Fatal(err)
	}
	if err := paths.EnsurePrivateDirectory(filepath.Join(home, "network")); err != nil {
		t.Fatal(err)
	}
	return home
}

func TestProjectsGroupsLaunchesIntoOneRow(t *testing.T) {
	home := projectsHome(t)
	directory := t.TempDir()
	write(t, paths.ManifestPath(directory), "")
	for _, launch := range []session.SessionInfo{
		{Directory: directory, Harness: "claude", Mode: "default"},
		{Directory: directory, Harness: "codex", Mode: "default"},
		{Directory: directory, Harness: "grok", Mode: "review"},
	} {
		if err := remember(home, launch); err != nil {
			t.Fatal(err)
		}
	}
	var mu sync.Mutex
	calls := 0
	rows, err := testProjects(t, home, func(_ context.Context, _ string) (network.ProjectContents, error) {
		mu.Lock()
		calls++
		mu.Unlock()
		return network.ProjectContents{Packages: []network.ProjectPackage{{Module: "github.com/o/r"}}}, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(rows) != 1 || len(rows[0].Launches) != 3 {
		t.Fatalf("want one row with three launches, got %+v", rows)
	}
	if calls != 1 || len(rows[0].Packages) != 1 {
		t.Fatalf("want one contents read and its packages, got calls=%d packages=%+v", calls, rows[0].Packages)
	}
}

func TestProjectsGroupsClonesAndTheirWorktrees(t *testing.T) {
	home := projectsHome(t)
	main := gitRepo(t)
	pathsRoot, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	clone := filepath.Join(pathsRoot, "clone")
	git(t, main, "clone", "-q", "--", main, clone)
	git(t, main, "remote", "add", "origin", "https://github.com/acme/project.git")
	git(t, clone, "remote", "set-url", "origin", "git@github.com:acme/project")
	userTree := filepath.Join(pathsRoot, "feature checkout")
	agentTree := filepath.Join(worktreesRoot(home), "project", "agent-feature")
	git(t, main, "worktree", "add", "-b", "feature", userTree)
	git(t, clone, "worktree", "add", "-b", "ap/feature", agentTree)
	write(t, filepath.Join(userTree, "dirty"), "untracked")
	g, _ := identityGateway(t, home, nil)
	for i, dir := range []string{main, clone, userTree} {
		identity, err := network.FolderIdentity(dir)
		if err != nil {
			t.Fatal(err)
		}
		info := session.SessionInfo{
			ID: filepath.Base(dir), Directory: dir, FolderID: identity, Harness: "codex", Transport: "acp",
			LastUsed: time.Unix(int64(i+1), 0), ProjectKey: "github.com/acme/project",
		}
		if err := session.UpsertSession(t.Context(), g.store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	rows, err := g.projects(t.Context(), "")
	if err != nil || len(rows) != 1 {
		t.Fatalf("projects: %+v, %v", rows, err)
	}
	row := rows[0]
	if row.Key != "github.com/acme/project" || row.Directory != clone || len(row.Checkouts) != 4 {
		t.Fatalf("project and checkouts: %+v", row)
	}
	if row.Checkouts[0].Kind != "main" || row.Checkouts[1].Kind != "clone" {
		t.Fatalf("main checkouts should precede worktrees: %+v", row.Checkouts)
	}
	for _, tree := range row.Checkouts[2:] {
		if tree.Kind != "worktree" || tree.AgentpackWorktree != (tree.Branch == "ap/feature") {
			t.Fatalf("worktree classification: %+v", tree)
		}
		if tree.Branch == "feature" && (tree.Main != main || tree.Dirty != 1 || tree.Sessions != 1) {
			t.Fatalf("user checkout details: %+v", tree)
		}
	}
	selected, err := g.projects(t.Context(), agentTree)
	if err != nil || len(selected) != 1 || selected[0].Directory != agentTree || len(selected[0].Checkouts) != 4 {
		t.Fatalf("explicit checkout: %+v, %v", selected, err)
	}
	ctx := session.WithActor(t.Context(), session.BrowserActor("owner@example.com"))
	if !g.knownDirectory(ctx, agentTree) {
		t.Fatal("a browser project action should accept the discovered linked checkout")
	}
}

func TestRemoveProjectCheckoutsRequiresConfirmationAndOnlyForgetsMain(t *testing.T) {
	main := gitRepo(t)
	linked := filepath.Join(t.TempDir(), "feature")
	git(t, main, "worktree", "add", "-b", "feature", linked)
	write(t, filepath.Join(linked, "dirty"), "untracked")
	home := projectsHome(t)
	g, _ := identityGateway(t, home, nil)
	parked := filepath.Join(worktreesRoot(home), "repo", "park-me")
	git(t, main, "worktree", "add", "-b", "ap/park-me", parked)
	write(t, filepath.Join(parked, "keep"), "preserve this change")
	if err := remember(home, session.SessionInfo{Directory: main, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	subfolder := folderFixture(t, main, "subfolder")
	if err := remember(home, session.SessionInfo{Directory: subfolder, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	if got := removeCheckouts(t, g, false, linked)[0]; got.Error != "dirty" || got.Removed {
		t.Fatalf("dirty checkout was not refused: %+v", got)
	}
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{ID: "session-open", Directory: linked, Transport: "acp", ProjectKey: "local:node:" + filepath.Join(main, ".git")}); err != nil {
		t.Fatal(err)
	}
	if got := removeCheckouts(t, g, false, linked)[0]; got.Error != "open_chat" || got.Removed {
		t.Fatalf("open chat was not refused: %+v", got)
	}
	results := removeCheckouts(t, g, true, linked, parked, main)
	if !results[0].Removed || results[0].Error != "" || !results[1].Removed || results[1].Error != "" || !results[2].Forgotten || results[2].Removed || results[2].Error != "" {
		t.Fatalf("batch remove: %+v", results)
	}
	if _, err := os.Stat(linked); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("linked checkout still exists: %v", err)
	}
	if out := git(t, main, "show", parkRef("park-me")+":keep"); out != "preserve this change" || !refExists(t, main, "refs/heads/ap/park-me") {
		t.Fatal("agentpack worktree removal should preserve its branch and uncommitted file")
	}
	fileIs(t, filepath.Join(main, "README.md"), "hello\n")
	if !refExists(t, main, "refs/heads/feature") || g.knownDirectory(t.Context(), main) || g.knownDirectory(t.Context(), subfolder) {
		t.Fatal("expected the branch to remain and the main checkout to be forgotten")
	}
	if saved, err := g.allLocalSessions(t.Context()); err != nil || len(saved) != 1 || saved[0].ID != "session-open" || saved[0].ProjectKey == "" {
		t.Fatalf("worktree removal should preserve its chat: %+v, %v", saved, err)
	}
	if rows, err := g.projects(t.Context(), ""); err != nil || len(rows) != 0 {
		t.Fatalf("removed and forgotten checkouts still appeared in projects: %+v, %v", rows, err)
	}
}

func TestRemoveProjectCheckoutsBlocksLegacyTerminalThroughSymlink(t *testing.T) {
	main := gitRepo(t)
	parent := t.TempDir()
	linked := filepath.Join(parent, "feature")
	git(t, main, "worktree", "add", "-b", "feature", linked)
	alias := filepath.Join(parent, "alias")
	if err := os.Symlink(linked, alias); err != nil {
		if runtime.GOOS != "windows" {
			t.Fatal(err)
		}
		alias = linked
	}
	g, _ := identityGateway(t, projectsHome(t), nil)
	legacy := session.SessionInfo{ID: "legacy-terminal", Directory: alias, Harness: "codex"}
	if err := session.UpsertSession(t.Context(), g.store.DB, legacy); err != nil {
		t.Fatal(err)
	}
	for _, force := range []bool{false, true} {
		got := removeCheckouts(t, g, force, linked)[0]
		if got.Error != errParkTerminal.Error() || got.Removed {
			t.Fatalf("force=%v: removal must block while the legacy terminal is live: %+v", force, got)
		}
	}
	fileIs(t, filepath.Join(linked, "README.md"), "hello\n")
}

func TestForgottenMainStaysHiddenWithActiveLinkedCheckout(t *testing.T) {
	main := gitRepo(t)
	parent, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	linked := filepath.Join(parent, "feature")
	git(t, main, "worktree", "add", "-b", "feature", linked)
	home := projectsHome(t)
	g, _ := identityGateway(t, home, nil)
	if err := remember(home, session.SessionInfo{Directory: main, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	folderID, err := network.FolderIdentity(linked)
	if err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{
		ID: "active-chat", Directory: linked, FolderID: folderID, Harness: "codex", Transport: "acp", LastUsed: time.Now(),
	}); err != nil {
		t.Fatal(err)
	}
	if got := removeCheckouts(t, g, false, main)[0]; !got.Forgotten || got.Error != "" {
		t.Fatalf("forget main: %+v", got)
	}
	rows, err := g.projects(t.Context(), "")
	if err != nil || len(rows) != 1 || rows[0].Directory != linked || len(rows[0].Checkouts) != 1 || rows[0].Checkouts[0].Directory != linked {
		t.Fatalf("expected only the active linked checkout: %+v, %v", rows, err)
	}
	folder, err := browsableFolder(main)
	if err != nil {
		t.Fatal(err)
	}
	if found, err := g.browsableRows(t.Context(), []network.RecentFolder{folder}, ""); err != nil || len(found) != 0 {
		t.Fatalf("discovery showed a forgotten main checkout: %+v, %v", found, err)
	}
	if err := remember(home, session.SessionInfo{Directory: main, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	rows, err = g.projects(t.Context(), "")
	if err != nil || len(rows) != 1 || rows[0].Directory != main || len(rows[0].Checkouts) != 2 {
		t.Fatalf("new launch should show main again: %+v, %v", rows, err)
	}
}

func removeCheckouts(t *testing.T, g *Gateway, force bool, directories ...string) []checkoutRemoval {
	t.Helper()
	body, err := json.Marshal(map[string]any{"force": force, "directories": directories})
	if err != nil {
		t.Fatal(err)
	}
	w := httptest.NewRecorder()
	g.serveRemoveCheckouts(w, httptest.NewRequest(http.MethodDelete, "/api/projects/checkouts", strings.NewReader(string(body))))
	var out struct{ Results []checkoutRemoval }
	if err := json.Unmarshal(w.Body.Bytes(), &out); w.Code != http.StatusOK || err != nil || len(out.Results) != len(directories) {
		t.Fatalf("remove: %d %s (%v)", w.Code, w.Body, err)
	}
	return out.Results
}

func TestProjectsMergesTrailingSlashDuplicates(t *testing.T) {
	home := projectsHome(t)
	directory := t.TempDir()
	write(t, paths.ManifestPath(directory), "")
	identity, err := network.FolderIdentity(directory)
	if err != nil {
		t.Fatal(err)
	}
	older := time.Now().UTC().Add(-time.Hour)
	newer := time.Now().UTC()
	store := statetest.Open(t, home)
	for i, info := range []session.SessionInfo{
		{ID: "session-old", Directory: directory + string(filepath.Separator), Harness: "claude", Mode: "default", FolderID: identity, LastUsed: older},
		{ID: "session-new", Directory: directory, Harness: "claude", Mode: "default", FolderID: identity, LastUsed: newer},
	} {
		if err := session.UpsertSession(context.Background(), store.DB, info); err != nil {
			t.Fatal(i, err)
		}
	}
	rows, err := testProjects(t, home, func(_ context.Context, _ string) (network.ProjectContents, error) {
		return network.ProjectContents{}, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(rows) != 1 || rows[0].Directory != directory || len(rows[0].Launches) != 1 {
		t.Fatalf("want one merged row for %s, got %+v", directory, rows)
	}
	if !rows[0].LastUsed.Equal(newer) || !rows[0].Launches[0].LastUsed.Equal(newer) {
		t.Fatalf("want newest last_used, got %+v", rows[0])
	}
}

func TestProjectsDoesNotReadUnavailableFolder(t *testing.T) {
	home := projectsHome(t)
	directory := t.TempDir()
	write(t, paths.ManifestPath(directory), "")
	if err := remember(home, session.SessionInfo{Directory: directory, Harness: "claude", Mode: "default", ProjectKey: "dir:node:" + directory}); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(directory); err != nil {
		t.Fatal(err)
	}
	var read []string
	rows, err := testProjects(t, home, func(_ context.Context, dir string) (network.ProjectContents, error) {
		read = append(read, dir)
		return network.ProjectContents{}, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(read) != 0 {
		t.Fatalf("unavailable folder must not be read, read %v", read)
	}
	if len(rows) != 1 || rows[0].Available || rows[0].UnavailableReason == "" {
		t.Fatalf("want one unavailable row with a reason, got %+v", rows)
	}
	data, err := json.Marshal(rows[0])
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(data), `"packages":[]`) || !strings.Contains(string(data), `"mcp":[]`) {
		t.Fatalf("empty lists must serialize as [], got %s", data)
	}
}

func TestProjectsIsolatesFailingFolder(t *testing.T) {
	home := projectsHome(t)
	good := t.TempDir()
	bad := t.TempDir()
	write(t, paths.ManifestPath(good), "")
	write(t, paths.ManifestPath(bad), "")
	for _, directory := range []string{good, bad} {
		if err := remember(home, session.SessionInfo{Directory: directory, Harness: "claude", Mode: "default"}); err != nil {
			t.Fatal(err)
		}
	}
	rows, err := testProjects(t, home, func(_ context.Context, dir string) (network.ProjectContents, error) {
		if dir == bad {
			return network.ProjectContents{}, errors.New("lock unreadable")
		}
		return network.ProjectContents{Packages: []network.ProjectPackage{{Module: "github.com/o/r"}}}, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	byDirectory := map[string]ProjectRow{}
	for _, row := range rows {
		byDirectory[row.Directory] = row
	}
	if len(rows) != 2 || byDirectory[good].Error != "" || len(byDirectory[good].Packages) != 1 {
		t.Fatalf("healthy folder must keep its contents, got %+v", rows)
	}
	if byDirectory[bad].Error != "lock unreadable" || len(byDirectory[bad].Packages) != 0 {
		t.Fatalf("failing folder must carry only its error, got %+v", byDirectory[bad])
	}
}

func TestForgetRecentWithoutHarnessOrModeRemovesWholeFolder(t *testing.T) {
	home := projectsHome(t)
	directory := t.TempDir()
	other := t.TempDir()
	for _, launch := range []session.SessionInfo{
		{Directory: directory, Harness: "claude", Mode: "default"},
		{Directory: directory + string(filepath.Separator), Harness: "codex", Mode: "review"},
		{Directory: other, Harness: "claude", Mode: "default"},
	} {
		if err := remember(home, launch); err != nil {
			t.Fatal(err)
		}
	}
	if err := network.ForgetRecent(t.Context(), statetest.Open(t, home), session.SessionInfo{Directory: directory}); err != nil {
		t.Fatal(err)
	}
	remaining, err := network.Recent(home)
	if err != nil {
		t.Fatal(err)
	}
	if len(remaining) != 1 || remaining[0].Directory != other {
		t.Fatalf("want only the other folder to remain, got %+v", remaining)
	}
}

// testProjects exercises the same grouping as GET /api/projects.
func testProjects(t *testing.T, home string, contents func(context.Context, string) (network.ProjectContents, error)) ([]ProjectRow, error) {
	recent, err := network.Recent(home)
	if err != nil {
		return nil, err
	}
	g := &Gateway{options: GatewayOptions{Home: home, Packages: contents}, store: statetest.Open(t, home)}
	return g.projectRows(t.Context(), network.RecentFolders(recent), nil, "")
}

func TestSaveProjectSettingsAcceptsBrowserFolderWithoutLaunches(t *testing.T) {
	home := projectsHome(t)
	g, _ := identityGateway(t, home, nil)
	saved := false
	g.options.SaveProject = func(context.Context, ProjectSettingsInput) error { saved = true; return nil }
	body := strings.NewReader(`{"directory":` + strconv.Quote(t.TempDir()) + `}`)
	request := httptest.NewRequest(http.MethodPut, "/api/projects/settings", body)
	rec := httptest.NewRecorder()
	g.saveProjectSettings(rec, request.WithContext(session.WithActor(request.Context(), session.Actor{Kind: "browser"})))
	if rec.Code != http.StatusNoContent || !saved {
		t.Fatalf("browser folder without launches: %d %s", rec.Code, rec.Body.String())
	}
	rec = httptest.NewRecorder()
	g.saveProjectSettings(rec, httptest.NewRequest(http.MethodPut, "/api/projects/settings", strings.NewReader(`{"directory":"/nonexistent-agentpack"}`)))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("missing folder: %d", rec.Code)
	}
}

func TestSaveProjectSettingsReportsRenameRejection(t *testing.T) {
	home := projectsHome(t)
	folder := seedFolder(t, home)
	g, _ := identityGateway(t, home, nil)
	const message = "MCP server name is already in use"
	g.options.SaveProject = func(_ context.Context, input ProjectSettingsInput) error {
		if input.RenameMCP["docs"] != "work" {
			t.Fatalf("rename_mcp was not decoded: %+v", input.RenameMCP)
		}
		return ProjectMCPRenameError(message)
	}
	body, err := json.Marshal(ProjectSettingsInput{Directory: folder, RenameMCP: map[string]string{"docs": "work"}})
	if err != nil {
		t.Fatal(err)
	}
	rec := httptest.NewRecorder()
	g.saveProjectSettings(rec, httptest.NewRequest(http.MethodPut, "/api/projects/settings", strings.NewReader(string(body))))
	if rec.Code != http.StatusBadRequest || strings.TrimSpace(rec.Body.String()) != message {
		t.Fatalf("rename rejection: %d %s", rec.Code, rec.Body.String())
	}
}
