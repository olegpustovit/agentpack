package gateway

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const (
	settingWorkspaceFolder = "workspace_folder"
	settingWorkspaceRoots  = "workspace_folder_roots"
	settingCleanAfter      = "worktree_clean_after"
	defaultCleanAfter      = "7d"
	parkRefPrefix          = "refs/agentpack/park/"
	moveRefPrefix          = "refs/agentpack/moves/"
	maxParkUntrackedBytes  = 100 << 20
)

var (
	errParkRunning   = errors.New("a turn is running in this worktree")
	errParkTerminal  = errors.New("a terminal is open in this worktree")
	errParkMoving    = errors.New("a move is under way for this worktree")
	errParkTooLarge = errors.New("untracked files to keep exceed 100 MB; remove some by hand")
)

func projectsRoot(folder string) string { return filepath.Join(folder, "projects") }

func parkRef(slug string) string { return parkRefPrefix + slug }

// snapshot records tracked and untracked (not ignored) files as a commit on top of HEAD using a
// temporary index. It touches neither the worktree, the main folder, nor the stash list. A clean
// worktree returns "" without writing a commit.
func snapshot(ctx context.Context, worktree string) (string, error) {
	status, err := readStatus(ctx, worktree)
	if err != nil {
		return "", err
	}
	if status.Dirty+status.Untracked == 0 {
		return "", nil
	}
	head, err := gitLine(ctx, worktree, "rev-parse", "HEAD")
	if err != nil {
		return "", err
	}
	branch, _ := gitLine(ctx, worktree, "symbolic-ref", "--short", "-q", "HEAD")
	tmp, err := os.CreateTemp("", "agentpack-park-index-*")
	if err != nil {
		return "", err
	}
	index := tmp.Name()
	_ = tmp.Close()
	defer os.Remove(index)
	env := []string{"GIT_INDEX_FILE=" + index}
	if _, err := runGitEnv(ctx, gitTimeout, worktree, env, "read-tree", "HEAD"); err != nil {
		return "", err
	}
	if _, err := runGitEnv(ctx, gitSlowTimeout, worktree, env, "add", "-A"); err != nil {
		return "", err
	}
	tree, err := gitLineEnv(ctx, worktree, env, "write-tree")
	if err != nil {
		return "", err
	}
	message := "agentpack"
	if branch != "" {
		message = "agentpack " + branch
	}
	return gitLine(ctx, worktree, "commit-tree", tree, "-p", head, "-m", message)
}

func untrackedKeepBytes(ctx context.Context, worktree string) (int64, error) {
	out, err := runGit(ctx, gitTimeout, worktree, "ls-files", "-z", "--others", "--exclude-standard")
	if err != nil {
		return 0, err
	}
	var total int64
	for _, entry := range strings.Split(out, "\x00") {
		if entry == "" {
			continue
		}
		info, err := os.Lstat(filepath.Join(worktree, filepath.FromSlash(entry)))
		if err != nil || !info.Mode().IsRegular() {
			continue
		}
		total += info.Size()
	}
	return total, nil
}

func (g *Gateway) nodeSetting(ctx context.Context, key string) (string, error) {
	var value string
	err := g.store.Reader.QueryRowContext(ctx, "SELECT value FROM node_settings WHERE node_id="+state.LocalNodeSQL+" AND key=?", key).Scan(&value)
	if errors.Is(err, sql.ErrNoRows) {
		return "", nil
	}
	return value, err
}

func (g *Gateway) setNodeSetting(ctx context.Context, key, value string) error {
	_, err := g.store.DB.ExecContext(ctx, "INSERT INTO node_settings(node_id,key,value) VALUES ("+state.LocalNodeSQL+",?,?) ON CONFLICT(node_id,key) DO UPDATE SET value=excluded.value", key, value)
	return err
}

func parseCleanAfter(value string) (time.Duration, bool) {
	switch value {
	case "1d":
		return 24 * time.Hour, true
	case "3d":
		return 3 * 24 * time.Hour, true
	case "7d", "":
		return 7 * 24 * time.Hour, true
	case "30d":
		return 30 * 24 * time.Hour, true
	case "never":
		return 0, true
	default:
		return 0, false
	}
}

func (g *Gateway) workspaceFolder(ctx context.Context) string {
	value, err := g.nodeSetting(ctx, settingWorkspaceFolder)
	if err != nil || value == "" {
		return g.options.Home
	}
	return filepath.Clean(value)
}

func (g *Gateway) trustedWorkspaces(ctx context.Context) []string {
	current := g.workspaceFolder(ctx)
	roots := []string{current}
	seen := map[string]bool{current: true}
	raw, _ := g.nodeSetting(ctx, settingWorkspaceRoots)
	if raw != "" {
		var listed []string
		if json.Unmarshal([]byte(raw), &listed) == nil {
			for _, root := range listed {
				root = filepath.Clean(root)
				if root == "" || seen[root] {
					continue
				}
				seen[root] = true
				roots = append(roots, root)
			}
		}
	}
	if !seen[g.options.Home] {
		roots = append(roots, g.options.Home)
	}
	return roots
}

func (g *Gateway) rememberWorkspace(ctx context.Context, folder string) error {
	folder = filepath.Clean(folder)
	roots := g.trustedWorkspaces(ctx)
	seen := map[string]bool{}
	var next []string
	for _, root := range append([]string{folder}, roots...) {
		root = filepath.Clean(root)
		if root == "" || seen[root] {
			continue
		}
		seen[root] = true
		next = append(next, root)
	}
	body, err := json.Marshal(next)
	if err != nil {
		return err
	}
	if err := g.setNodeSetting(ctx, settingWorkspaceRoots, string(body)); err != nil {
		return err
	}
	return g.setNodeSetting(ctx, settingWorkspaceFolder, folder)
}

func (g *Gateway) cleanAfter(ctx context.Context) (time.Duration, string) {
	value, _ := g.nodeSetting(ctx, settingCleanAfter)
	if value == "" {
		value = defaultCleanAfter
	}
	d, ok := parseCleanAfter(value)
	if !ok {
		return 7 * 24 * time.Hour, defaultCleanAfter
	}
	return d, value
}

func (g *Gateway) workspaceFor(ctx context.Context, dir string) (string, bool) {
	for _, folder := range g.trustedWorkspaces(ctx) {
		if insideWorktrees(folder, dir) {
			return folder, true
		}
	}
	return "", false
}

func (g *Gateway) insideTrustedWorktrees(ctx context.Context, dir string) bool {
	_, ok := g.workspaceFor(ctx, dir)
	return ok
}

func worktreeSlugOf(folder, dir string) (slug string, root string, ok bool) {
	rel, err := filepath.Rel(worktreesRoot(folder), filepath.Clean(dir))
	if err != nil || rel == "." || strings.HasPrefix(rel, "..") {
		return "", "", false
	}
	parts := strings.Split(rel, string(filepath.Separator))
	if len(parts) < 2 || parts[0] == "" || parts[1] == "" {
		return "", "", false
	}
	root = filepath.Join(worktreesRoot(folder), parts[0], parts[1])
	return parts[1], root, true
}

type parkBlockers struct {
	runningTurn bool
	terminal    bool
	moving      bool
	sessions    []session.SessionInfo
}

func (g *Gateway) worktreeParkBlockers(ctx context.Context, root string, sessions []session.SessionInfo) parkBlockers {
	var block parkBlockers
	for _, info := range sessions {
		if !within(root, info.Directory) {
			continue
		}
		block.sessions = append(block.sessions, info)
		if info.EndedAt.IsZero() && (info.Transport == "shell" || info.Transport == "terminal") {
			block.terminal = true
		}
		if info.EndedAt.IsZero() && info.Transport == "acp" && info.ConversationState == "working" {
			block.runningTurn = true
		}
		if info.ID != "" {
			if oid, err := gitLine(ctx, info.Directory, "rev-parse", "-q", "--verify", moveRefPrefix+info.ID); err == nil && oid != "" {
				block.moving = true
			} else if info.WorktreeOf != "" {
				if oid, err := gitLine(ctx, info.WorktreeOf, "rev-parse", "-q", "--verify", moveRefPrefix+info.ID); err == nil && oid != "" {
					block.moving = true
				}
			}
		}
	}
	return block
}

func (g *Gateway) stopIdleWorktreeAgents(ctx context.Context, root string, sessions []session.SessionInfo) error {
	for _, info := range sessions {
		if !within(root, info.Directory) || !info.EndedAt.IsZero() || info.Transport != "acp" {
			continue
		}
		if err := network.StopWorker(ctx, g.options.Home, info.ID); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
	}
	return nil
}

// park stores the worktree's uncommitted files as refs/agentpack/park/<slug> and removes the folder.
// The branch stays. Data safety: the park ref is written and verified before the folder is deleted.
func (g *Gateway) park(ctx context.Context, root string) error {
	ctx, event := obs.Start(ctx, "gateway", "worktree_park")
	defer event.End()
	folder, ok := g.workspaceFor(ctx, root)
	if !ok {
		return errNotWorktree
	}
	slug, root, ok := worktreeSlugOf(folder, root)
	if !ok {
		return errNotWorktree
	}
	main, top, err := worktreeMain(ctx, folder, root)
	if err != nil {
		return err
	}
	sessions, err := g.worktreeSessions(ctx)
	if err != nil {
		event.Fail(err)
		return err
	}
	block := g.worktreeParkBlockers(ctx, root, sessions)
	switch {
	case block.runningTurn:
		return errParkRunning
	case block.terminal:
		return errParkTerminal
	case block.moving:
		return errParkMoving
	}
	if bytes, err := untrackedKeepBytes(ctx, root); err != nil {
		event.Fail(err)
		return err
	} else if bytes > maxParkUntrackedBytes {
		return errParkTooLarge
	}
	if err := g.stopIdleWorktreeAgents(ctx, root, block.sessions); err != nil {
		event.Fail(err)
		return err
	}
	snap, err := snapshot(ctx, root)
	if err != nil {
		event.Fail(err)
		return err
	}
	if snap != "" {
		if _, err := runGit(ctx, gitTimeout, top, "cat-file", "-e", snap+"^{commit}"); err != nil {
			event.Fail(err)
			return err
		}
		ref := parkRef(slug)
		if _, err := runGit(ctx, gitTimeout, top, "update-ref", ref, snap); err != nil {
			event.Fail(err)
			return err
		}
		if got, err := gitLine(ctx, top, "rev-parse", "-q", "--verify", ref); err != nil || got != snap {
			err = fmt.Errorf("park ref missing after write")
			event.Fail(err)
			return err
		}
	}
	if _, err := runGit(ctx, gitTimeout, main, "worktree", "remove", "--force", top); err != nil {
		event.Fail(err)
		return err
	}
	event.Set("parked", true)
	return nil
}

// restore brings a parked worktree back before its agent or a terminal starts.
func (g *Gateway) restoreSessionWorktree(ctx context.Context, info session.SessionInfo) error {
	if info.Directory == "" {
		return nil
	}
	if _, err := os.Stat(info.Directory); err == nil {
		return nil
	}
	folder, ok := g.workspaceFor(ctx, info.Directory)
	if !ok {
		// Directory string still names a worktree under a trusted root even when the folder is gone.
		for _, candidate := range g.trustedWorkspaces(ctx) {
			if _, _, ok := worktreeSlugOf(candidate, info.Directory); ok {
				folder, ok = candidate, true
				break
			}
		}
		if !ok {
			return nil
		}
	}
	slug, root, ok := worktreeSlugOf(folder, info.Directory)
	if !ok {
		return nil
	}
	main := info.WorktreeOf
	if main == "" {
		return nil
	}
	ctx, event := obs.Start(ctx, "gateway", "worktree_restore")
	defer event.End()
	event.Set("session_id", info.ID)
	top, _, _, err := worktreeSource(ctx, main)
	if err != nil {
		event.Fail(err)
		return err
	}
	ref := parkRef(slug)
	snap, snapErr := gitLine(ctx, top, "rev-parse", "-q", "--verify", ref)
	branch := "ap/" + slug
	if snap != "" {
		if msg, err := gitLine(ctx, top, "log", "-1", "--pretty=%s", snap); err == nil {
			if name, ok := strings.CutPrefix(msg, "agentpack "); ok && name != "" {
				branch = name
			}
		}
	}
	if _, err := os.Stat(root); err == nil {
		if snap != "" {
			_, _ = runGit(ctx, gitTimeout, top, "update-ref", "-d", ref)
		}
		return nil
	}
	if err := os.MkdirAll(filepath.Dir(root), 0o700); err != nil {
		event.Fail(err)
		return err
	}
	branchOK := false
	if _, err := runGit(ctx, gitTimeout, top, "show-ref", "--verify", "--quiet", "refs/heads/"+branch); err == nil {
		branchOK = true
	}
	inUse := false
	if branchOK {
		if entries, err := listWorktrees(ctx, top); err == nil {
			for _, entry := range entries {
				if entry.branch == branch {
					inUse = true
					break
				}
			}
		}
	}
	switch {
	case branchOK && !inUse:
		if _, err := runGit(ctx, gitSlowTimeout, top, "worktree", "add", root, branch); err != nil {
			event.Fail(err)
			return err
		}
	case snap != "":
		parent, err := gitLine(ctx, top, "rev-parse", snap+"^")
		if err != nil {
			event.Fail(err)
			return err
		}
		if _, err := runGit(ctx, gitSlowTimeout, top, "worktree", "add", "--detach", root, parent); err != nil {
			event.Fail(err)
			return err
		}
	default:
		err := errors.New("worktree is gone and has no park snapshot")
		event.Fail(err)
		return err
	}
	if snap != "" {
		if _, err := runGit(ctx, gitSlowTimeout, root, "restore", "--source="+snap, "--worktree", "--", "."); err != nil {
			event.Fail(err)
			return err
		}
	}
	if err := copyWorktreeIncludes(ctx, top, root); err != nil {
		event.Fail(err)
		return err
	}
	if _, err := os.Stat(filepath.Join(root, ".gitmodules")); err == nil {
		if _, err := runGit(ctx, gitSlowTimeout, root, "submodule", "update", "--init"); err != nil {
			event.Fail(err)
			return err
		}
	}
	if snapErr == nil && snap != "" {
		if _, err := runGit(ctx, gitTimeout, top, "update-ref", "-d", ref); err != nil {
			event.Fail(err)
			return err
		}
	}
	event.Set("restored", true)
	return nil
}

type cleanResult struct {
	Parked  int   `json:"parked"`
	Removed int   `json:"removed"`
	Freed   int64 `json:"freed"`
}

func (g *Gateway) worktreeLastUsed(root string, sessions []session.SessionInfo) time.Time {
	var latest time.Time
	for _, info := range sessions {
		if within(root, info.Directory) && info.LastUsed.After(latest) {
			latest = info.LastUsed
		}
	}
	if !latest.IsZero() {
		return latest
	}
	if info, err := os.Stat(root); err == nil {
		return info.ModTime().UTC()
	}
	return time.Time{}
}

func (g *Gateway) openChatsIn(root string, sessions []session.SessionInfo) bool {
	for _, info := range sessions {
		if within(root, info.Directory) && info.ClosedAt.IsZero() && info.Transport == "acp" {
			return true
		}
	}
	return false
}

func (g *Gateway) cleanWorktrees(ctx context.Context, force bool) (cleanResult, error) {
	ctx, event := obs.Start(ctx, "gateway", "worktrees")
	defer event.End()
	var result cleanResult
	if !gitAvailable() {
		return result, nil
	}
	idleFor, _ := g.cleanAfter(ctx)
	if !force && idleFor == 0 {
		return result, nil
	}
	sessions, err := g.allLocalSessions(ctx)
	if err != nil {
		event.Fail(err)
		return result, err
	}
	now := time.Now().UTC()
	for _, folder := range g.trustedWorkspaces(ctx) {
		g.cleanWorkspaceFolder(ctx, folder, sessions, idleFor, force, now, &result)
	}
	event.Set("parked", result.Parked)
	event.Set("removed", result.Removed)
	return result, nil
}

func (g *Gateway) allLocalSessions(ctx context.Context) ([]session.SessionInfo, error) {
	return session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+" FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND hidden=0 AND directory<>''")
}

func (g *Gateway) cleanWorkspaceFolder(ctx context.Context, folder string, sessions []session.SessionInfo, idleFor time.Duration, force bool, now time.Time, result *cleanResult) {
	root := worktreesRoot(folder)
	projects, _ := os.ReadDir(root)
	for _, project := range projects {
		parent := filepath.Join(root, project.Name())
		if !project.IsDir() {
			continue
		}
		entries, _ := os.ReadDir(parent)
		for _, entry := range entries {
			path := filepath.Join(parent, entry.Name())
			if !entry.IsDir() {
				continue
			}
			g.cleanOneWorktree(ctx, folder, path, sessions, idleFor, force, now, result)
		}
		if left, err := os.ReadDir(parent); err == nil && len(left) == 0 {
			_ = os.Remove(parent)
		}
	}
	g.cleanParkedRefs(ctx, folder, sessions, result)
	g.cleanProjects(ctx, folder, sessions, idleFor, force, now, result)
	g.cleanMoveLeftovers(ctx, folder, now, result)
}

func (g *Gateway) cleanOneWorktree(ctx context.Context, folder, path string, sessions []session.SessionInfo, idleFor time.Duration, force bool, now time.Time, result *cleanResult) {
	block := g.worktreeParkBlockers(ctx, path, sessions)
	if block.runningTurn || block.terminal || block.moving {
		return
	}
	used := g.worktreeLastUsed(path, sessions)
	if !force && idleFor > 0 && !used.IsZero() && now.Sub(used) < idleFor {
		return
	}
	main, top, err := worktreeMain(ctx, folder, path)
	if err != nil {
		if g.openChatsIn(path, sessions) {
			return
		}
		size := dirSize(path)
		if err := os.RemoveAll(path); err == nil {
			result.Removed++
			result.Freed += size
		}
		return
	}
	status, err := readStatus(ctx, path)
	if err != nil {
		return
	}
	mainHead, _ := gitLine(ctx, main, "rev-parse", "HEAD")
	isMerged := false
	unpushed := 0
	if mainHead != "" && status.Head != "" {
		isMerged, unpushed = g.worktreeAncestry(ctx, path, mainHead, status)
		isMerged = isMerged || pullRequestMerged(ctx, path, status)
	}
	clean := status.Dirty+status.Untracked == 0
	if clean && isMerged {
		size := dirSize(path)
		branch := status.Branch
		if err := removeWorktree(ctx, folder, top, false); err != nil {
			return
		}
		if branch != "" {
			_, _ = runGit(ctx, gitTimeout, main, "branch", "-d", branch)
		}
		result.Removed++
		result.Freed += size
		return
	}
	// Has commits or changes → park. Clean and fully merged was handled above; when in doubt, keep.
	if clean && unpushed == 0 && !isMerged {
		return
	}
	size := dirSize(path)
	if err := g.park(ctx, path); err != nil {
		if !errors.Is(err, errParkTooLarge) && !errors.Is(err, errParkRunning) && !errors.Is(err, errParkTerminal) {
			obs.From(ctx).Fail(err)
		}
		return
	}
	result.Parked++
	result.Freed += size
}

func (g *Gateway) cleanParkedRefs(ctx context.Context, folder string, sessions []session.SessionInfo, result *cleanResult) {
	mains := map[string]bool{}
	for _, info := range sessions {
		if info.WorktreeOf != "" {
			mains[info.WorktreeOf] = true
		}
	}
	for main := range mains {
		top, err := gitLine(ctx, main, "rev-parse", "--show-toplevel")
		if err != nil {
			continue
		}
		out, err := runGit(ctx, gitTimeout, top, "for-each-ref", "--format=%(refname)", parkRefPrefix)
		if err != nil {
			continue
		}
		for _, ref := range strings.Split(strings.TrimSpace(out), "\n") {
			if ref == "" {
				continue
			}
			slug := strings.TrimPrefix(ref, parkRefPrefix)
			hash := projectHash(top)
			path := filepath.Join(worktreesRoot(folder), hash, slug)
			if g.openChatsIn(path, sessions) {
				// Open chat still points here: only delete when closed and merged.
				closed := true
				for _, info := range sessions {
					if within(path, info.Directory) && info.ClosedAt.IsZero() && info.Transport == "acp" {
						closed = false
						break
					}
				}
				if !closed {
					continue
				}
			}
			branch := "ap/" + slug
			if msg, err := gitLine(ctx, top, "log", "-1", "--pretty=%s", ref); err == nil {
				if name, ok := strings.CutPrefix(msg, "agentpack "); ok && name != "" {
					branch = name
				}
			}
			mainHead, err := gitLine(ctx, main, "rev-parse", "HEAD")
			if err != nil {
				continue
			}
			branchHead, err := gitLine(ctx, top, "rev-parse", "-q", "--verify", "refs/heads/"+branch)
			if err != nil || branchHead == "" {
				// Keep a park snapshot that still holds uncommitted files even if the branch is gone.
				if snap, err := gitLine(ctx, top, "rev-parse", ref); err == nil {
					if parent, err := gitLine(ctx, top, "rev-parse", snap+"^"); err == nil {
						if _, err := runGit(ctx, gitTimeout, top, "diff-tree", "--quiet", parent, snap); err != nil {
							continue
						}
					}
				}
				_, _ = runGit(ctx, gitTimeout, top, "update-ref", "-d", ref)
				result.Removed++
				continue
			}
			if !merged(ctx, top, mainHead, branchHead) && !pullRequestMerged(ctx, top, worktreeStatus{Branch: branch, Head: branchHead, Upstream: "origin/" + branch}) {
				continue
			}
			// A park snapshot with uncommitted files is the only copy; keep it.
			if snap, err := gitLine(ctx, top, "rev-parse", ref); err == nil {
				if parent, err := gitLine(ctx, top, "rev-parse", snap+"^"); err == nil {
					if _, err := runGit(ctx, gitTimeout, top, "diff-tree", "--quiet", parent, snap); err != nil {
						continue
					}
				}
			}
			// Chat must be closed.
			for _, info := range sessions {
				if within(path, info.Directory) && info.ClosedAt.IsZero() && info.Transport == "acp" {
					goto nextRef
				}
			}
			_, _ = runGit(ctx, gitTimeout, top, "update-ref", "-d", ref)
			_, _ = runGit(ctx, gitTimeout, top, "branch", "-d", branch)
			result.Removed++
		nextRef:
		}
	}
}

func (g *Gateway) cleanProjects(ctx context.Context, folder string, sessions []session.SessionInfo, idleFor time.Duration, force bool, now time.Time, result *cleanResult) {
	root := projectsRoot(folder)
	entries, err := os.ReadDir(root)
	if err != nil {
		return
	}
	wait := idleFor * 2
	if force {
		wait = 0
	}
	if !force && idleFor == 0 {
		return
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		path := filepath.Join(root, entry.Name())
		used := false
		for _, info := range sessions {
			if within(path, info.Directory) || within(path, info.WorktreeOf) {
				used = true
				break
			}
		}
		if used {
			continue
		}
		if trees, err := listWorktrees(ctx, path); err == nil && len(trees) > 1 {
			continue
		}
		info, err := os.Stat(path)
		if err != nil {
			continue
		}
		if wait > 0 && now.Sub(info.ModTime()) < wait {
			continue
		}
		// Every branch pushed: refuse if any local commit is missing from its upstream.
		out, err := runGit(ctx, gitTimeout, path, "for-each-ref", "--format=%(refname:short) %(upstream:track)", "refs/heads")
		if err != nil {
			continue
		}
		unpushed := false
		for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
			if strings.Contains(line, "ahead") {
				unpushed = true
				break
			}
		}
		if unpushed {
			continue
		}
		size := dirSize(path)
		if err := os.RemoveAll(path); err == nil {
			result.Removed++
			result.Freed += size
		}
	}
}

func (g *Gateway) cleanMoveLeftovers(ctx context.Context, folder string, now time.Time, result *cleanResult) {
	moves := filepath.Join(folder, "moves")
	entries, _ := os.ReadDir(moves)
	for _, entry := range entries {
		path := filepath.Join(moves, entry.Name())
		info, err := entry.Info()
		if err != nil || now.Sub(info.ModTime()) < 24*time.Hour {
			continue
		}
		size := dirSize(path)
		if !entry.IsDir() {
			if st, err := os.Stat(path); err == nil {
				size = st.Size()
			}
		}
		if err := os.RemoveAll(path); err == nil {
			result.Removed++
			result.Freed += size
		}
	}
}

func (g *Gateway) runWorktreeCleanup(ctx context.Context, interval time.Duration) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		if _, err := g.cleanWorktrees(ctx, false); err != nil {
			obs.From(ctx).Fail(err)
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func readParkedWorktree(ctx context.Context, main, ref, path string) worktreeRow {
	row := worktreeRow{Path: path, Main: main, Parked: true, Sessions: []string{}}
	slug := strings.TrimPrefix(ref, parkRefPrefix)
	row.Branch = "ap/" + slug
	if msg, err := gitLine(ctx, main, "log", "-1", "--pretty=%s", ref); err == nil {
		if name, ok := strings.CutPrefix(msg, "agentpack "); ok && name != "" {
			row.Branch = name
		}
	}
	snap, err := gitLine(ctx, main, "rev-parse", ref)
	if err != nil {
		return row
	}
	row.Head = snap
	parent, err := gitLine(ctx, main, "rev-parse", snap+"^")
	if err == nil {
		out, err := runGit(ctx, gitTimeout, main, "diff-tree", "--no-commit-id", "--name-status", "-r", parent, snap)
		if err == nil {
			for _, line := range strings.Split(strings.TrimSpace(out), "\n") {
				if line == "" {
					continue
				}
				if strings.HasPrefix(line, "A\t") {
					row.Untracked++
				} else {
					row.Dirty++
				}
			}
		}
	}
	if mainHead, err := gitLine(ctx, main, "rev-parse", "HEAD"); err == nil {
		if branchHead, err := gitLine(ctx, main, "rev-parse", "-q", "--verify", "refs/heads/"+row.Branch); err == nil && branchHead != "" {
			row.Head = branchHead
			ahead, _, _ := aheadBehind(ctx, main, mainHead, branchHead)
			row.Unpushed = ahead
			row.Merged = ahead == 0 && merged(ctx, main, mainHead, branchHead)
		}
	}
	row.Base, _ = gitLine(ctx, main, "symbolic-ref", "--short", "-q", "HEAD")
	return row
}
