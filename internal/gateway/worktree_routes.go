package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"maps"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"golang.org/x/sync/errgroup"
	"golang.org/x/sync/singleflight"
)

func (g *Gateway) registerWorktrees(mux routeRegistrar) {
	mux.HandleFunc("GET /api/worktrees", g.serveWorktrees)
	mux.HandleFunc("POST /api/worktrees/remove", g.serveWorktreeRemove)
	mux.HandleFunc("DELETE /api/projects/checkouts", g.serveRemoveCheckouts)
	mux.HandleFunc("POST /api/worktrees/push", g.serveWorktreePush)
	mux.HandleFunc("GET /api/worktrees/settings", g.serveWorktreeSettings)
	mux.HandleFunc("PUT /api/worktrees/settings", g.serveWorktreeSettingsPut)
	mux.HandleFunc("POST /api/worktrees/clean", g.serveWorktreeClean)
	mux.HandleFunc("GET /api/sessions/{id}/git", g.serveSessionGit)
	mux.HandleFunc("POST /api/sessions/{id}/git/commit", g.serveSessionCommit)
	mux.HandleFunc("POST /api/sessions/{id}/git/pr", g.serveSessionPR)
	mux.HandleFunc("POST /api/sessions/{id}/git/merge", g.serveSessionMerge)
}

func gitFailure(w http.ResponseWriter, r *http.Request, status int, err error, extra map[string]any) {
	if status >= 500 {
		obs.From(r.Context()).Fail(err)
	}
	body := map[string]any{"error": obs.Redact(err.Error())}
	for key, value := range extra {
		body[key] = value
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}

// A selected worktree must be listed by Git for a repository the actor can start in.
func (g *Gateway) sessionWorktreeFolder(ctx context.Context, actor session.Actor, main, worktree string) (string, error) {
	if !g.startableDirectory(ctx, actor, main) {
		return "", errors.New("choose a recent folder from this node")
	}
	if !gitAvailable() {
		return "", errors.New("git is not installed on this machine")
	}
	if worktree == "new" {
		return "", nil
	}
	// An existing worktree: git must list it for the same repository as main.
	folder, ok := g.workspaceFor(ctx, filepath.Clean(worktree))
	if !ok {
		return "", errNotWorktree
	}
	worktreeTop, root, err := worktreeMain(ctx, folder, filepath.Clean(worktree))
	if err != nil {
		return "", err
	}
	top, err := network.GitLine(ctx, main, "rev-parse", "--show-toplevel")
	if err != nil || filepath.Clean(top) != filepath.Clean(worktreeTop) {
		return "", errNotWorktree
	}
	real, err := filepath.EvalSymlinks(main)
	if err != nil {
		return "", err
	}
	rel, err := filepath.Rel(top, real)
	if err != nil || strings.HasPrefix(rel, "..") {
		return "", errNotWorktree
	}
	return filepath.Join(root, rel), nil
}

func (g *Gateway) preflightSessionWorktree(ctx context.Context, actor session.Actor, input chatStartRequest) error {
	if input.Worktree == "" {
		return nil
	}
	main := filepath.Clean(input.Directory)
	dir, err := g.sessionWorktreeFolder(ctx, actor, main, input.Worktree)
	if err != nil {
		return &sessionWorktreeError{err}
	}
	if input.Worktree != "new" {
		if _, err := network.FolderIdentity(dir); err != nil {
			return &sessionWorktreeError{errors.New("the selected worktree no longer has this project folder")}
		}
		return nil
	}
	top, _, _, err := worktreeSource(ctx, main)
	if err != nil {
		return &sessionWorktreeError{err}
	}
	if input.Carry {
		unmerged, err := network.GitLine(ctx, top, "ls-files", "--unmerged")
		if err != nil {
			return &sessionWorktreeError{err}
		}
		if unmerged != "" {
			return &sessionWorktreeError{errors.New("resolve conflicts in the main folder before carrying changes to the new worktree")}
		}
	}
	return nil
}

type sessionWorktreeError struct{ error }

func (g *Gateway) newSessionWorktree(ctx context.Context, actor session.Actor, main, worktree, name, baseRef string, carry bool) (string, error) {
	dir, err := g.sessionWorktreeFolder(ctx, actor, main, worktree)
	if err != nil || worktree != "new" {
		return dir, err
	}
	ctx, event := obs.Start(ctx, "gateway", "worktree_create")
	defer event.End()
	created, err := createWorktree(ctx, g.workspaceFolder(ctx), main, worktreeSlug(name), carry, baseRef)
	if err != nil {
		event.Fail(err)
		return "", err
	}
	if key, _, _, err := projectartifacts.PackIdentity(ctx, g.store, created.Directory); err == nil && key != "" {
		g.projectsService().ProjectPackState(ctx, key, created.Directory)
	}
	return created.Directory, nil
}

// definitionRootFor is what a session in a worktree of main uses for packages and modes: the main
// folder's own definition root, so staging, logins and MCP sign-ins stay the project's.
func (g *Gateway) definitionRootFor(ctx context.Context, main, workspace string) string {
	if definition, bound, err := network.ProjectDefinition(g.options.Home, workspace, true); err == nil {
		if definition != "" {
			return definition
		}
		if bound != "" {
			return bound
		}
	} else {
		projectartifacts.RecordPackError(ctx, "resolve worktree pack", err)
	}
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err == nil {
		for _, entry := range recent {
			if filepath.Clean(entry.Directory) == filepath.Clean(main) && entry.DefinitionRoot != "" {
				if identity, err := network.FolderIdentity(main); err == nil && network.SameFolder(entry.FolderID, identity) {
					return entry.DefinitionRoot
				}
				break
			}
		}
	}
	return main
}

// knownWorktree accepts a session directory inside a worktree whose main folder is known here.
func (g *Gateway) knownWorktree(ctx context.Context, dir string) bool {
	folder, ok := g.workspaceFor(ctx, dir)
	if !ok {
		return false
	}
	main, _, err := worktreeMain(ctx, folder, dir)
	return err == nil && g.knownDirectory(ctx, main)
}

type worktreeRow struct {
	worktreeStatus
	Path     string     `json:"path"`
	Main     string     `json:"main,omitempty"`
	Base     string     `json:"base,omitempty"`
	Unpushed int        `json:"unpushed"`
	Merged   bool       `json:"merged"`
	Orphaned bool       `json:"orphaned"`
	Sessions []string   `json:"sessions"`
	Running  int        `json:"running"`
	Size     int64      `json:"size"`
	Idle     bool       `json:"idle"`
	Parked   bool       `json:"parked"`
	LastUsed *time.Time `json:"last_used,omitempty"`
	Error    string     `json:"error,omitempty"`
}

func (g *Gateway) worktreeSessions(ctx context.Context) ([]session.SessionInfo, error) {
	return session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+" FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND hidden=0 AND closed_at=0 AND directory<>''")
}

func within(root, dir string) bool {
	rel, err := filepath.Rel(root, filepath.Clean(dir))
	return err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

// serveWorktrees lists every worktree agentpack made on this machine, with what is still in it.
func (g *Gateway) serveWorktrees(w http.ResponseWriter, r *http.Request) {
	rows := []worktreeRow{}
	if !gitAvailable() {
		network.WriteJSON(w, map[string]any{"git": false, "worktrees": rows})
		return
	}
	sessions, err := g.worktreeSessions(r.Context())
	if err != nil {
		gitFailure(w, r, http.StatusInternalServerError, err, nil)
		return
	}
	allSessions, err := g.allLocalSessions(r.Context())
	if err != nil {
		gitFailure(w, r, http.StatusInternalServerError, err, nil)
		return
	}
	idleFor, _ := g.cleanAfter(r.Context())
	var directories []string
	seen := map[string]bool{}
	if directory := r.URL.Query().Get("directory"); directory != "" {
		if !filepath.IsAbs(directory) {
			badRequest(w, errFolderPath.Error())
			return
		}
		actor, _ := session.ActorFrom(r.Context())
		if !g.startableDirectory(r.Context(), actor, directory) {
			badRequest(w, "choose a project folder from this node")
			return
		}
		entries, _ := network.ListWorktrees(r.Context(), directory)
		for _, entry := range entries {
			if g.insideTrustedWorktrees(r.Context(), entry.Path) {
				directories = append(directories, entry.Path)
				seen[entry.Path] = true
			}
		}
	} else {
		for _, folder := range g.trustedWorkspaces(r.Context()) {
			root := worktreesRoot(folder)
			if paths.RequiresUserAccess(root) {
				continue
			}
			projects, _ := os.ReadDir(root)
			for _, project := range projects {
				parent := filepath.Join(root, project.Name())
				if !project.IsDir() || paths.RequiresUserAccess(parent) {
					continue
				}
				entries, _ := os.ReadDir(parent)
				for _, entry := range entries {
					path := filepath.Join(parent, entry.Name())
					if entry.IsDir() && !paths.GitMetadataRequiresUserAccess(path) && !seen[path] {
						directories = append(directories, path)
						seen[path] = true
					}
				}
			}
		}
	}
	rows = make([]worktreeRow, len(directories))
	var group errgroup.Group
	group.SetLimit(8)
	for i, path := range directories {
		group.Go(func() error {
			rows[i] = g.worktreeRow(r.Context(), path, sessions, allSessions, idleFor)
			return nil
		})
	}
	_ = group.Wait()
	if r.URL.Query().Get("directory") == "" {
		rows = append(rows, g.parkedWorktreeRows(r.Context(), allSessions, seen)...)
	}
	network.WriteJSON(w, map[string]any{"git": true, "worktrees": rows})
}

func (g *Gateway) worktreeRow(ctx context.Context, path string, sessions, allSessions []session.SessionInfo, idleFor time.Duration) worktreeRow {
	row := worktreeRow{Path: path, Sessions: []string{}, Size: dirSize(path)}
	for _, session := range sessions {
		if within(path, session.Directory) {
			row.Sessions = append(row.Sessions, session.ID)
			if session.EndedAt.IsZero() {
				row.Running++
			}
		}
	}
	if used := g.worktreeLastUsed(path, allSessions); !used.IsZero() {
		row.LastUsed = &used
		row.Idle = idleFor > 0 && row.Running == 0 && time.Since(used) >= idleFor
	}
	folder, ok := g.workspaceFor(ctx, path)
	if !ok {
		row.Orphaned = true
		return row
	}
	main, _, err := worktreeMain(ctx, folder, path)
	if err != nil {
		row.Orphaned = true
		return row
	}
	row.Main = main
	if row.worktreeStatus, err = readStatus(ctx, path); err != nil {
		row.Error = err.Error()
		return row
	}
	row.Base, _ = network.GitLine(ctx, main, "symbolic-ref", "--short", "-q", "HEAD")
	if mainHead, err := network.GitLine(ctx, main, "rev-parse", "HEAD"); err == nil && row.Head != "" {
		row.Merged, row.Unpushed = g.worktreeAncestry(ctx, path, mainHead, row.worktreeStatus)
		row.Merged = row.Merged || pullRequestMerged(ctx, path, row.worktreeStatus)
	}
	return row
}

func (g *Gateway) parkedWorktreeRows(ctx context.Context, sessions []session.SessionInfo, skip map[string]bool) []worktreeRow {
	mains := map[string]bool{}
	for _, info := range sessions {
		if info.WorktreeOf != "" {
			mains[info.WorktreeOf] = true
		}
	}
	var rows []worktreeRow
	for main := range mains {
		top, err := network.GitLine(ctx, main, "rev-parse", "--show-toplevel")
		if err != nil {
			continue
		}
		out, err := network.RunGit(ctx, network.GitTimeout, top, "for-each-ref", "--format=%(refname)", parkRefPrefix)
		if err != nil {
			continue
		}
		hash := projectHash(top)
		for _, ref := range strings.Split(strings.TrimSpace(out), "\n") {
			if ref == "" {
				continue
			}
			slug := strings.TrimPrefix(ref, parkRefPrefix)
			for _, folder := range g.trustedWorkspaces(ctx) {
				path := filepath.Join(worktreesRoot(folder), hash, slug)
				if skip[path] {
					continue
				}
				skip[path] = true
				row := readParkedWorktree(ctx, main, ref, path)
				if used := g.worktreeLastUsed(path, sessions); !used.IsZero() {
					row.LastUsed = &used
				}
				for _, info := range sessions {
					if within(path, info.Directory) {
						row.Sessions = append(row.Sessions, info.ID)
					}
				}
				rows = append(rows, row)
				break
			}
		}
	}
	return rows
}

func (g *Gateway) serveWorktreeSettings(w http.ResponseWriter, r *http.Request) {
	_, clean := g.cleanAfter(r.Context())
	network.WriteJSON(w, map[string]string{"folder": g.workspaceFolder(r.Context()), "clean_after": clean})
}

func (g *Gateway) serveWorktreeSettingsPut(w http.ResponseWriter, r *http.Request) {
	if !g.requireOwner(w, r) {
		return
	}
	var input struct {
		Folder     *string `json:"folder"`
		CleanAfter *string `json:"clean_after"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if input.Folder != nil {
		folder := filepath.Clean(strings.TrimSpace(*input.Folder))
		if !filepath.IsAbs(folder) {
			badRequest(w, "folder must be absolute")
			return
		}
		if err := os.MkdirAll(worktreesRoot(folder), 0o700); err != nil {
			gitFailure(w, r, http.StatusBadRequest, err, nil)
			return
		}
		if err := g.rememberWorkspace(r.Context(), folder); err != nil {
			gitFailure(w, r, http.StatusInternalServerError, err, nil)
			return
		}
	}
	if input.CleanAfter != nil {
		if _, ok := parseCleanAfter(*input.CleanAfter); !ok {
			badRequest(w, "clean_after must be 1d, 3d, 7d, 30d or never")
			return
		}
		if err := g.setNodeSetting(r.Context(), settingCleanAfter, *input.CleanAfter); err != nil {
			gitFailure(w, r, http.StatusInternalServerError, err, nil)
			return
		}
	}
	_, clean := g.cleanAfter(r.Context())
	network.WriteJSON(w, map[string]string{"folder": g.workspaceFolder(r.Context()), "clean_after": clean})
}

func (g *Gateway) serveWorktreeClean(w http.ResponseWriter, r *http.Request) {
	if !g.requireOwner(w, r) {
		return
	}
	result, err := g.cleanWorktrees(r.Context(), true)
	if err != nil {
		gitFailure(w, r, http.StatusInternalServerError, err, nil)
		return
	}
	network.WriteJSON(w, result)
}

// worktreeDivergence caches commit history for a pair of immutable tips; the
// working tree and upstream counts still come from the current git status.
type worktreeDivergence struct {
	base, head string
	at         time.Time
	ahead      int
}

func (g *Gateway) worktreeAncestry(ctx context.Context, path, base string, status worktreeStatus) (bool, int) {
	if status.Upstream != "" {
		return merged(ctx, path, base, status.Head), status.Ahead
	}
	g.worktreeHistoryMu.Lock()
	cached := g.worktreeHistory[path]
	g.worktreeHistoryMu.Unlock()
	if cached.base == base && cached.head == status.Head && time.Since(cached.at) < 30*time.Second {
		return cached.ahead == 0, cached.ahead
	}
	ahead, _, err := aheadBehind(ctx, path, base, status.Head)
	if err != nil {
		return false, 0
	}
	g.worktreeHistoryMu.Lock()
	if g.worktreeHistory == nil || len(g.worktreeHistory) >= 128 {
		g.worktreeHistory = make(map[string]worktreeDivergence)
	}
	g.worktreeHistory[path] = worktreeDivergence{base: base, head: status.Head, at: time.Now(), ahead: ahead}
	g.worktreeHistoryMu.Unlock()
	return ahead == 0, ahead
}

// worktreeRoot validates a client-named worktree: a folder directly under <workspace>/worktrees/<hash>.
func (g *Gateway) worktreeRoot(ctx context.Context, path string) (string, bool) {
	path = filepath.Clean(path)
	if !filepath.IsAbs(path) {
		return path, false
	}
	folder, ok := g.workspaceFor(ctx, path)
	return path, ok && filepath.Dir(filepath.Dir(path)) == worktreesRoot(folder)
}

func (g *Gateway) serveWorktreeRemove(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Path    string `json:"path"`
		Discard bool   `json:"discard"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	path, ok := g.worktreeRoot(r.Context(), input.Path)
	if !ok {
		http.Error(w, "choose a worktree from this machine", http.StatusBadRequest)
		return
	}
	sessions, err := g.worktreeSessions(r.Context())
	if err != nil {
		gitFailure(w, r, http.StatusInternalServerError, err, nil)
		return
	}
	for _, session := range sessions {
		if within(path, session.Directory) && session.EndedAt.IsZero() {
			gitFailure(w, r, http.StatusConflict, errors.New("Stop the sessions running in this worktree first."), nil)
			return
		}
	}
	folder, _ := g.workspaceFor(r.Context(), path)
	g.appLifecycle.Lock()
	defer g.appLifecycle.Unlock()
	if err := g.projectsService().StopAppsIn(r.Context(), path); err != nil {
		gitFailure(w, r, http.StatusConflict, err, nil)
		return
	}
	if err := removeWorktree(r.Context(), folder, path, input.Discard); err != nil {
		gitFailure(w, r, http.StatusConflict, err, nil)
		return
	}
	network.WriteJSON(w, map[string]bool{"removed": true})
}

type checkoutRemoval struct {
	Directory string `json:"directory"`
	Removed   bool   `json:"removed"`
	Forgotten bool   `json:"forgotten"`
	Error     string `json:"error"`
}

var errCheckoutDirty = errors.New("dirty")
var errCheckoutOpenChat = errors.New("open_chat")

func (g *Gateway) serveRemoveCheckouts(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Directories []string `json:"directories"`
		Force       bool     `json:"force"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	ctx := r.Context()
	sessions, err := g.allLocalSessions(ctx)
	if err != nil {
		fail(w, r, err)
		return
	}
	results := make([]checkoutRemoval, 0, len(input.Directories))
	changed := false
	for _, directory := range input.Directories {
		result := checkoutRemoval{Directory: directory}
		if err := g.removeProjectCheckout(ctx, &result, sessions, input.Force); err != nil {
			// Git errors can carry absolute paths; record a failure without including them.
			if errors.Is(err, errCheckoutDirty) || errors.Is(err, errCheckoutOpenChat) || errors.Is(err, errFolderPath) || errors.Is(err, errParkTerminal) {
				result.Error = err.Error()
			} else {
				result.Error = "Couldn't remove or forget the checkout."
			}
			obs.From(ctx).Fail(errors.New(result.Error))
		}
		changed = changed || result.Removed || result.Forgotten
		results = append(results, result)
	}
	if changed {
		g.found.mu.Lock()
		g.found.at = time.Time{}
		g.found.mu.Unlock()
		g.emitEvent(eventMessage{Topic: "projects"})
	}
	network.WriteJSON(w, struct {
		Results []checkoutRemoval `json:"results"`
	}{results})
}

func (g *Gateway) removeProjectCheckout(ctx context.Context, result *checkoutRemoval, sessions []session.SessionInfo, force bool) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if !filepath.IsAbs(result.Directory) || strings.ContainsRune(result.Directory, 0) {
		return errFolderPath
	}
	directory := filepath.Clean(result.Directory)
	root, err := filepath.EvalSymlinks(directory)
	if err != nil {
		return err
	}
	var main string
	var mainCheckout bool
	git, _ := paths.LookPathForBackground("git")
	if git != "" {
		// Only an exact linked entry in its own repository can reach the filesystem mutation.
		entries, err := network.ListWorktrees(ctx, root)
		if err != nil && folderMarker(root, ".git") {
			return err
		}
		for i, entry := range entries {
			if !entry.Bare && !entry.Prunable && (root == entry.Path || directory == entry.Path) {
				if i == 0 {
					mainCheckout = true
				} else {
					main = entries[0].Path
				}
				break
			}
		}
	}
	if !force && g.openChatsIn(root, sessions) {
		return errCheckoutOpenChat
	}
	if main == "" {
		forget := map[string]bool{directory: true, root: true}
		if mainCheckout {
			for _, info := range sessions {
				if forget[info.Directory] || !withinCheckout(root, info.Directory) {
					continue
				}
				if top, err := network.GitLine(ctx, info.Directory, "rev-parse", "--show-toplevel"); err == nil && filepath.Clean(top) == root {
					forget[info.Directory] = true
				}
			}
		}
		if err := network.ForgetCheckout(ctx, g.store, root, slices.Collect(maps.Keys(forget))); err != nil {
			return err
		}
		result.Forgotten = true
		return nil
	}
	if !force {
		status, err := readStatus(ctx, root)
		if err != nil {
			return err
		}
		if status.Dirty+status.Untracked > 0 {
			return errCheckoutDirty
		}
	}
	block := g.worktreeParkBlockers(ctx, root, sessions)
	if block.moving {
		return errParkMoving
	}
	if block.terminal {
		return errParkTerminal
	}
	if force {
		if err := g.stopIdleWorktreeAgents(ctx, block.sessions); err != nil {
			return err
		}
	}
	if g.insideTrustedWorktrees(ctx, directory) {
		if err := g.park(ctx, directory); err != nil {
			return err
		}
	} else {
		g.appLifecycle.Lock()
		defer g.appLifecycle.Unlock()
		if err := g.projectsService().StopAppsIn(ctx, root); err != nil {
			return err
		}
		args := []string{"worktree", "remove"}
		if force {
			args = append(args, "--force")
		}
		if _, err := network.RunGit(ctx, network.GitTimeout, main, append(args, "--", root)...); err != nil {
			return err
		}
	}
	result.Removed = true
	return nil
}

func (g *Gateway) serveWorktreePush(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Path string `json:"path"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	path, ok := g.worktreeRoot(r.Context(), input.Path)
	if !ok {
		http.Error(w, "choose a worktree from this machine", http.StatusBadRequest)
		return
	}
	folder, _ := g.workspaceFor(r.Context(), path)
	if _, _, err := worktreeMain(r.Context(), folder, path); err != nil {
		gitFailure(w, r, http.StatusBadRequest, err, nil)
		return
	}
	branch, err := network.GitLine(r.Context(), path, "symbolic-ref", "--short", "HEAD")
	if err != nil {
		gitFailure(w, r, http.StatusConflict, errors.New("The worktree is not on a branch."), nil)
		return
	}
	if _, err := network.RunGit(r.Context(), gitSlowTimeout, path, "push", "-u", "origin", branch); err != nil {
		gitFailure(w, r, http.StatusBadGateway, err, nil)
		return
	}
	network.WriteJSON(w, map[string]bool{"pushed": true})
}

type checkSummary struct {
	Total   int `json:"total"`
	Passed  int `json:"passed"`
	Failed  int `json:"failed"`
	Pending int `json:"pending"`
}

type pullRequest struct {
	Number int          `json:"number"`
	URL    string       `json:"url"`
	State  string       `json:"state"`
	Checks checkSummary `json:"checks"`
	head   string
}

type sessionGit struct {
	Available bool `json:"available"`
	Deferred  bool `json:"deferred,omitempty"`
	// Removed is a worktree session whose worktree no longer exists.
	Removed bool `json:"removed,omitempty"`
	// Parked is a worktree whose folder was removed by clean-up; sending restores it.
	Parked bool `json:"parked,omitempty"`
	worktreeStatus
	Base     string       `json:"base,omitempty"`
	Worktree bool         `json:"worktree"`
	Path     string       `json:"path,omitempty"`
	Main     string       `json:"main,omitempty"`
	Merged   bool         `json:"merged"`
	Added    int          `json:"added"`
	Deleted  int          `json:"deleted"`
	GH       bool         `json:"gh"`
	PR       *pullRequest `json:"pr,omitempty"`
}

// localSession reads a session this machine runs; a peer's session is reached with ?node=.
func (g *Gateway) localSession(w http.ResponseWriter, r *http.Request) (session.SessionInfo, bool) {
	info, err := session.StoredSession(r.Context(), g.store.Reader, r.PathValue("id"))
	if err != nil {
		http.Error(w, "session not found", http.StatusNotFound)
		return info, false
	}
	local, err := g.store.NodeID(r.Context())
	if err != nil || info.NodeID != local || info.Directory == "" {
		http.Error(w, "session not found", http.StatusNotFound)
		return info, false
	}
	return info, true
}

func (g *Gateway) readSessionGit(ctx context.Context, info session.SessionInfo) sessionGit {
	result := sessionGit{}
	if !gitAvailable() {
		return result
	}
	var main, root string
	var worktreeErr error
	var checks sync.WaitGroup
	checks.Go(func() {
		if folder, ok := g.workspaceFor(ctx, info.Directory); ok {
			main, root, worktreeErr = worktreeMain(ctx, folder, info.Directory)
		} else {
			worktreeErr = errNotWorktree
		}
	})
	status, err := readStatus(ctx, info.Directory)
	checks.Wait()
	if err != nil {
		if parked := g.readParkedSessionGit(ctx, info); parked.Parked {
			return parked
		}
		result.Removed = g.insideTrustedWorktrees(ctx, info.Directory)
		result.Worktree = result.Removed
		return result
	}
	result.Available, result.worktreeStatus = true, status
	// Lines changed: a worktree against where it left the main folder, a shared folder uncommitted only.
	since := "HEAD"
	if worktreeErr == nil {
		result.Worktree, result.Path, result.Main = true, root, main
		var mainHead string
		checks.Go(func() { result.Base, _ = network.GitLine(ctx, main, "symbolic-ref", "--short", "-q", "HEAD") })
		checks.Go(func() { mainHead, _ = network.GitLine(ctx, main, "rev-parse", "HEAD") })
		checks.Wait()
		if mainHead != "" && status.Head != "" {
			graph := worktreeCommitGraph(ctx, root, mainHead, status.Head)
			result.Ahead, result.Behind, result.Merged = graph.ahead, graph.behind, graph.fork == status.Head
			if graph.fork != "" {
				since = graph.fork
			}
		}
	} else if status.Upstream != "" {
		result.Base = status.Upstream
	}
	if status.Head != "" {
		result.Added, result.Deleted = sessionDiffstat(ctx, info.Directory, since, status)
	}
	if _, err := paths.LookPathForBackground("gh"); err == nil {
		result.GH = true
		if status.Branch != "" {
			result.PR = g.backgroundPullRequest(ctx, info.Directory, status.Branch)
		}
	}
	return result
}

func (g *Gateway) readParkedSessionGit(ctx context.Context, info session.SessionInfo) sessionGit {
	result := sessionGit{}
	folder := ""
	for _, candidate := range g.trustedWorkspaces(ctx) {
		if _, _, ok := worktreeSlugOf(candidate, info.Directory); ok {
			folder = candidate
			break
		}
	}
	if folder == "" || info.WorktreeOf == "" {
		return result
	}
	slug, root, ok := worktreeSlugOf(folder, info.Directory)
	if !ok {
		return result
	}
	top, err := network.GitLine(ctx, info.WorktreeOf, "rev-parse", "--show-toplevel")
	if err != nil {
		return result
	}
	ref := parkRef(slug)
	snap, err := network.GitLine(ctx, top, "rev-parse", "-q", "--verify", ref)
	if err != nil || snap == "" {
		return result
	}
	row := readParkedWorktree(ctx, info.WorktreeOf, ref, root)
	result.Parked = true
	result.Worktree = true
	result.Available = true
	result.Path = root
	result.Main = info.WorktreeOf
	result.Branch = row.Branch
	result.Head = row.Head
	result.Base = row.Base
	result.Dirty = row.Dirty
	result.Untracked = row.Untracked
	result.Ahead = row.Unpushed
	result.Merged = row.Merged
	return result
}

type diffstatKey struct {
	directory, base, head string
	indexTime             time.Time
	indexSize             int64
}

type cachedDiffstat struct {
	index          os.FileInfo
	added, deleted int
}

var sessionDiffstats struct {
	sync.Mutex
	values map[diffstatKey]cachedDiffstat
}

func sessionDiffstat(ctx context.Context, dir, since string, status worktreeStatus) (int, int) {
	args := []string{"diff", "--shortstat", since}
	key := diffstatKey{directory: dir, base: since, head: status.Head}
	cacheable := !status.unstaged
	var index os.FileInfo
	var indexPath string
	if cacheable && status.Dirty != 0 {
		indexPath, _ = network.GitLine(ctx, dir, "rev-parse", "--path-format=absolute", "--git-path", "index")
		index, _ = os.Stat(indexPath)
		cacheable = index != nil && index.Mode().IsRegular()
		if cacheable {
			key.indexTime, key.indexSize = index.ModTime(), index.Size()
			args = []string{"diff", "--cached", "--shortstat", since}
		}
	} else if cacheable {
		if since == "HEAD" {
			return 0, 0
		}
		args = []string{"diff", "--shortstat", since, status.Head}
	}
	if cacheable {
		sessionDiffstats.Lock()
		cached, ok := sessionDiffstats.values[key]
		sessionDiffstats.Unlock()
		if ok && (index == nil || cached.index != nil && os.SameFile(index, cached.index)) {
			return cached.added, cached.deleted
		}
	}
	stat, err := network.GitLine(ctx, dir, args...)
	if err != nil {
		return 0, 0
	}
	added, deleted := shortstat(stat)
	if index != nil && cacheable {
		current, err := os.Stat(indexPath)
		cacheable = err == nil && os.SameFile(index, current) && current.ModTime() == key.indexTime && current.Size() == key.indexSize
	}
	if cacheable {
		sessionDiffstats.Lock()
		if len(sessionDiffstats.values) >= 128 || sessionDiffstats.values == nil {
			sessionDiffstats.values = make(map[diffstatKey]cachedDiffstat)
		}
		sessionDiffstats.values[key] = cachedDiffstat{index, added, deleted}
		sessionDiffstats.Unlock()
	}
	return added, deleted
}

type commitGraph struct {
	ahead, behind int
	fork          string
}

var commitGraphs struct {
	sync.Mutex
	byHead map[[2]string]commitGraph
}

func worktreeCommitGraph(ctx context.Context, dir, main, head string) commitGraph {
	key := [2]string{main, head}
	commitGraphs.Lock()
	cached, ok := commitGraphs.byHead[key]
	commitGraphs.Unlock()
	if ok {
		return cached
	}
	var graph commitGraph
	var countErr, forkErr error
	var checks sync.WaitGroup
	checks.Go(func() { graph.ahead, graph.behind, countErr = aheadBehind(ctx, dir, main, head) })
	checks.Go(func() { graph.fork, forkErr = network.GitLine(ctx, dir, "merge-base", main, head) })
	checks.Wait()
	if countErr == nil && forkErr == nil {
		commitGraphs.Lock()
		if len(commitGraphs.byHead) >= 128 || commitGraphs.byHead == nil {
			commitGraphs.byHead = make(map[[2]string]commitGraph)
		}
		commitGraphs.byHead[key] = graph
		commitGraphs.Unlock()
	}
	return graph
}

var shortstatNumber = regexp.MustCompile(`(\d+) (insertion|deletion)`)

// shortstat reads "3 files changed, 10 insertions(+), 2 deletions(-)".
func shortstat(line string) (added, deleted int) {
	for _, match := range shortstatNumber.FindAllStringSubmatch(line, -1) {
		n, _ := strconv.Atoi(match[1])
		if match[2] == "insertion" {
			added = n
		} else {
			deleted = n
		}
	}
	return added, deleted
}

func (g *Gateway) serveSessionGit(w http.ResponseWriter, r *http.Request) {
	info, ok := g.localSession(w, r)
	if !ok {
		return
	}
	if r.URL.Query().Get("inspect") != "1" && (paths.RequiresUserAccess(info.WorktreeOf) || paths.GitMetadataRequiresUserAccess(info.Directory)) {
		network.WriteJSON(w, sessionGit{Deferred: true})
		return
	}
	network.WriteJSON(w, g.readSessionGit(r.Context(), info))
}

var (
	prMu      sync.Mutex
	prRefresh singleflight.Group
	prCache   = map[string]struct {
		at time.Time
		pr *pullRequest
	}{}
	// ghTimeout bounds one gh call; prCacheTTL is how long a PR read is reused.
	ghTimeout  = 5 * time.Second
	prCacheTTL = 30 * time.Second
)

// Git status is visible immediately; a changed PR refreshes the active inspector through /api/events.
func (g *Gateway) backgroundPullRequest(ctx context.Context, dir, branch string) *pullRequest {
	key := dir + "\x00" + branch
	prMu.Lock()
	cached, found := prCache[key]
	prMu.Unlock()
	if !found || time.Since(cached.at) >= prCacheTTL {
		_ = prRefresh.DoChan(key, func() (any, error) {
			next := cachedPullRequest(context.WithoutCancel(ctx), dir, branch)
			if cached.pr == nil && next != nil || cached.pr != nil && (next == nil || *cached.pr != *next) {
				g.emitEvent(eventMessage{Topic: "session-git"})
			}
			return nil, nil
		})
	}
	return cached.pr
}

// cachedPullRequest asks gh for the branch's pull request, at most every 30 s per branch.
// A failure (no PR, no login, no network) reads as no pull request.
func cachedPullRequest(ctx context.Context, dir, branch string) *pullRequest {
	key := dir + "\x00" + branch
	prMu.Lock()
	cached, ok := prCache[key]
	prMu.Unlock()
	if ok && time.Since(cached.at) < prCacheTTL {
		return cached.pr
	}
	pr := viewPullRequest(ctx, dir, branch)
	prMu.Lock()
	prCache[key] = struct {
		at time.Time
		pr *pullRequest
	}{time.Now(), pr}
	prMu.Unlock()
	return pr
}

// pullRequestMerged is how a squash or rebase merge shows, which leaves no merge in the local
// branch: the branch was pushed, gh reports its pull request merged, and the commit checked out
// is one the pull request contained. Without gh it is false.
func pullRequestMerged(ctx context.Context, dir string, status worktreeStatus) bool {
	if status.Branch == "" || status.Upstream == "" || status.Head == "" {
		return false
	}
	if _, err := paths.LookPathForBackground("gh"); err != nil {
		return false
	}
	pr := cachedPullRequest(ctx, dir, status.Branch)
	return pr != nil && pr.State == "MERGED" && pr.head != "" && merged(ctx, dir, pr.head, status.Head)
}

func forgetPullRequest(dir, branch string) {
	prMu.Lock()
	delete(prCache, dir+"\x00"+branch)
	prMu.Unlock()
}

func runGH(ctx context.Context, timeout time.Duration, dir string, args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	exe, err := paths.LookPathForBackground("gh")
	if err != nil {
		return "", err
	}
	command := exec.CommandContext(ctx, exe, args...)
	command.Dir = dir
	command.Env = append(os.Environ(), "GH_PROMPT_DISABLED=1", "NO_COLOR=1")
	out, err := command.Output()
	if err != nil {
		var exit *exec.ExitError
		if errors.As(err, &exit) && len(exit.Stderr) > 0 {
			return string(out), errors.New(strings.TrimSpace(string(exit.Stderr)))
		}
	}
	return string(out), err
}

func viewPullRequest(ctx context.Context, dir, branch string) *pullRequest {
	out, err := runGH(ctx, ghTimeout, dir, "pr", "view", branch, "--json", "number,url,state,headRefOid,statusCheckRollup")
	if err != nil {
		return nil
	}
	var body struct {
		Number int    `json:"number"`
		URL    string `json:"url"`
		State  string `json:"state"`
		Head   string `json:"headRefOid"`
		Checks []struct {
			Status     string `json:"status"`
			Conclusion string `json:"conclusion"`
			State      string `json:"state"`
		} `json:"statusCheckRollup"`
	}
	if json.Unmarshal([]byte(out), &body) != nil || body.Number == 0 {
		return nil
	}
	pr := &pullRequest{Number: body.Number, URL: body.URL, State: body.State, head: body.Head}
	for _, check := range body.Checks {
		pr.Checks.Total++
		// Check runs report status and conclusion; commit statuses report state.
		switch outcome := strings.ToUpper(network.CmpOr(check.Conclusion, check.State)); {
		case outcome == "SUCCESS" || outcome == "NEUTRAL" || outcome == "SKIPPED":
			pr.Checks.Passed++
		case outcome == "" || outcome == "PENDING" || outcome == "EXPECTED" || check.Status != "" && check.Status != "COMPLETED":
			pr.Checks.Pending++
		default:
			pr.Checks.Failed++
		}
	}
	return pr
}

// worktreeSession is the shared guard for commit, PR and merge: the caller may write to the
// session and it runs in a worktree. In a shared folder, other agents' edits would be swept in.
func (g *Gateway) worktreeSession(w http.ResponseWriter, r *http.Request) (info session.SessionInfo, main, root string, ok bool) {
	info, ok = g.localSession(w, r)
	if !ok || !session.AuthorizeWrite(w, r, info) {
		return info, "", "", false
	}
	folder, ok := g.workspaceFor(r.Context(), info.Directory)
	if !ok {
		gitFailure(w, r, http.StatusConflict, errors.New("Only sessions in their own worktree can commit, open pull requests or merge."), nil)
		return info, "", "", false
	}
	main, root, err := worktreeMain(r.Context(), folder, info.Directory)
	if err != nil {
		gitFailure(w, r, http.StatusConflict, errors.New("Only sessions in their own worktree can commit, open pull requests or merge."), nil)
		return info, "", "", false
	}
	return info, main, root, true
}

func (g *Gateway) serveSessionCommit(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Message string `json:"message"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	input.Message = strings.TrimSpace(input.Message)
	if input.Message == "" {
		http.Error(w, "a commit message is required", http.StatusBadRequest)
		return
	}
	_, _, root, ok := g.worktreeSession(w, r)
	if !ok {
		return
	}
	if _, err := network.RunGit(r.Context(), network.GitTimeout, root, "add", "-A"); err != nil {
		gitFailure(w, r, http.StatusConflict, err, nil)
		return
	}
	if status, err := readStatus(r.Context(), root); err == nil && status.Dirty == 0 {
		gitFailure(w, r, http.StatusConflict, errors.New("Nothing to commit."), nil)
		return
	}
	if _, err := network.RunGit(r.Context(), network.GitTimeout, root, "commit", "-q", "-m", input.Message); err != nil {
		gitFailure(w, r, http.StatusConflict, err, nil)
		return
	}
	head, _ := network.GitLine(r.Context(), root, "rev-parse", "HEAD")
	network.WriteJSON(w, map[string]string{"commit": head})
}

var githubRemote = regexp.MustCompile(`^(?:https://(?:[^@/]+@)?github\.com/|git@github\.com:|ssh://git@github\.com/)([^/]+)/([^/]+?)(?:\.git)?/?$`)

// compareURL is GitHub's page for opening a pull request by hand, or "" for another host.
func compareURL(remote, base, branch string) string {
	match := githubRemote.FindStringSubmatch(strings.TrimSpace(remote))
	if match == nil {
		return ""
	}
	return "https://github.com/" + match[1] + "/" + match[2] + "/compare/" + url.PathEscape(base) + "..." + url.PathEscape(branch) + "?expand=1"
}

// serveSessionPR pushes the worktree's branch, then opens a pull request with gh, or returns
// GitHub's compare page when gh is not installed.
func (g *Gateway) serveSessionPR(w http.ResponseWriter, r *http.Request) {
	_, main, root, ok := g.worktreeSession(w, r)
	if !ok {
		return
	}
	branch, err := network.GitLine(r.Context(), root, "symbolic-ref", "--short", "HEAD")
	if err != nil {
		gitFailure(w, r, http.StatusConflict, errors.New("The worktree is not on a branch."), nil)
		return
	}
	if _, err := network.RunGit(r.Context(), gitSlowTimeout, root, "push", "-u", "origin", branch); err != nil {
		gitFailure(w, r, http.StatusBadGateway, err, nil)
		return
	}
	defer forgetPullRequest(root, branch)
	if _, err := paths.LookPathForBackground("gh"); err == nil {
		if pr := viewPullRequest(r.Context(), root, branch); pr != nil && pr.State == "OPEN" {
			network.WriteJSON(w, map[string]any{"pushed": true, "created": false, "url": pr.URL})
			return
		}
		args := []string{"pr", "create", "--fill", "--head", branch}
		if base, err := network.GitLine(r.Context(), main, "symbolic-ref", "--short", "-q", "HEAD"); err == nil && base != "" {
			args = append(args, "--base", base)
		}
		out, err := runGH(r.Context(), gitSlowTimeout, root, args...)
		if err != nil {
			gitFailure(w, r, http.StatusBadGateway, err, nil)
			return
		}
		lines := strings.Fields(out)
		created := ""
		if len(lines) > 0 {
			created = lines[len(lines)-1]
		}
		network.WriteJSON(w, map[string]any{"pushed": true, "created": true, "url": created})
		return
	}
	remote, _ := network.GitLine(r.Context(), root, "remote", "get-url", "origin")
	base, _ := network.GitLine(r.Context(), main, "symbolic-ref", "--short", "-q", "HEAD")
	network.WriteJSON(w, map[string]any{"pushed": true, "created": false, "url": compareURL(remote, network.CmpOr(base, "main"), branch)})
}

// serveSessionMerge merges the worktree's branch into the main folder with --no-ff, only when the
// main folder is on a branch and has no uncommitted changes. A conflict is aborted and answers 409.
func (g *Gateway) serveSessionMerge(w http.ResponseWriter, r *http.Request) {
	_, main, root, ok := g.worktreeSession(w, r)
	if !ok {
		return
	}
	branch, err := network.GitLine(r.Context(), root, "symbolic-ref", "--short", "HEAD")
	if err != nil {
		gitFailure(w, r, http.StatusConflict, errors.New("The worktree is not on a branch."), nil)
		return
	}
	if status, err := readStatus(r.Context(), root); err != nil || status.Dirty > 0 {
		gitFailure(w, r, http.StatusConflict, errors.New("Commit the worktree's changes before merging."), nil)
		return
	}
	if _, err := network.GitLine(r.Context(), main, "symbolic-ref", "-q", "HEAD"); err != nil {
		gitFailure(w, r, http.StatusConflict, errors.New("The main folder is not on a branch."), nil)
		return
	}
	if out, err := network.GitLine(r.Context(), main, "status", "--porcelain", "--untracked-files=no"); err != nil || out != "" {
		gitFailure(w, r, http.StatusConflict, errors.New("The main folder has uncommitted changes."), nil)
		return
	}
	if _, err := network.RunGit(r.Context(), gitSlowTimeout, main, "merge", "--no-ff", "--no-edit", branch); err != nil {
		_, _ = network.RunGit(context.WithoutCancel(r.Context()), network.GitTimeout, main, "merge", "--abort")
		gitFailure(w, r, http.StatusConflict, errors.New("The branch conflicts with the main folder. Nothing was merged."), map[string]any{"conflict": true})
		return
	}
	network.WriteJSON(w, map[string]bool{"merged": true})
}

// removeClosedWorktree runs after a session is closed: its worktree goes when no other
// session uses it, it has no changes and its commits are on the main folder's branch or in a
// merged pull request.
func (g *Gateway) removeClosedWorktree(ctx context.Context, info session.SessionInfo) {
	folder, ok := g.workspaceFor(ctx, info.Directory)
	if !ok || paths.RequiresUserAccess(info.WorktreeOf) || paths.GitMetadataRequiresUserAccess(info.Directory) {
		return
	}
	ctx, event := obs.Start(ctx, "gateway", "worktree_auto_remove")
	defer event.End()
	event.Set("session_id", info.ID)
	main, root, err := worktreeMain(ctx, folder, info.Directory)
	if err != nil {
		return
	}
	sessions, err := g.worktreeSessions(ctx)
	if err != nil {
		event.Fail(err)
		return
	}
	for _, session := range sessions {
		if within(root, session.Directory) {
			return
		}
	}
	status, err := readStatus(ctx, root)
	if err != nil || status.Dirty+status.Untracked > 0 {
		return
	}
	mainHead, err := network.GitLine(ctx, main, "rev-parse", "HEAD")
	if (err != nil || !merged(ctx, root, mainHead, "HEAD")) && !pullRequestMerged(ctx, root, status) {
		return
	}
	if _, err := network.RunGit(ctx, network.GitTimeout, main, "worktree", "remove", root); err != nil {
		event.Fail(err)
		return
	}
	event.Set("removed", true)
}
