package gateway

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestSnapshotRoundTripKeepsChangesAndLeavesMainAlone(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	created, err := createWorktree(t.Context(), home, main, "snap", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "README.md"), "edited\n")
	write(t, filepath.Join(created.Path, "gone.md"), "x\n")
	git(t, created.Path, "add", "README.md", "gone.md")
	git(t, created.Path, "commit", "-q", "-m", "prep")
	if err := os.Rename(filepath.Join(created.Path, "README.md"), filepath.Join(created.Path, "MOVED.md")); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "untracked.txt"), "new\n")
	if err := os.Remove(filepath.Join(created.Path, "gone.md")); err != nil {
		t.Fatal(err)
	}

	beforeMain := git(t, main, "status", "--porcelain")
	beforeStash := git(t, main, "stash", "list")
	snap, err := snapshot(t.Context(), created.Path)
	if err != nil || snap == "" {
		t.Fatalf("snapshot = %q %v", snap, err)
	}
	if after := git(t, main, "status", "--porcelain"); after != beforeMain {
		t.Fatalf("main folder changed: %q -> %q", beforeMain, after)
	}
	if stash := git(t, main, "stash", "list"); stash != beforeStash {
		t.Fatalf("stash list changed: %q -> %q", beforeStash, stash)
	}
	if status := git(t, created.Path, "status", "--porcelain"); !strings.Contains(status, "untracked.txt") {
		t.Fatalf("snapshot touched the worktree status: %q", status)
	}

	// Park and restore round-trip.
	g, origin := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	_ = origin
	info := session.SessionInfo{ID: "session-park", Directory: created.Path, WorktreeOf: main, Transport: "acp", ConversationState: "idle", LastUsed: time.Now().Add(-48 * time.Hour)}
	ended := time.Now().Add(-time.Hour)
	info.EndedAt = ended
	if err := session.UpsertSession(t.Context(), g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	if err := g.park(t.Context(), created.Path); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(created.Path); !os.IsNotExist(err) {
		t.Fatalf("worktree still present: %v", err)
	}
	ref := parkRef("snap")
	if oid, err := network.GitLine(t.Context(), main, "rev-parse", "-q", "--verify", ref); err != nil || oid == "" {
		t.Fatalf("park ref missing: %v", err)
	}
	if err := g.restoreSessionWorktree(t.Context(), info); err != nil {
		t.Fatal(err)
	}
	for file, want := range map[string]string{"MOVED.md": "edited\n", "untracked.txt": "new\n"} {
		if got, err := os.ReadFile(filepath.Join(created.Path, file)); err != nil || string(got) != want {
			t.Errorf("%s = %q %v", file, got, err)
		}
	}
	if _, err := os.Stat(filepath.Join(created.Path, "gone.md")); !os.IsNotExist(err) {
		t.Fatal("deleted file came back")
	}
	if _, err := network.GitLine(t.Context(), main, "rev-parse", "-q", "--verify", ref); err == nil {
		t.Fatal("park ref remained after restore")
	}
}

func TestParkRefusesRunningTurnTerminalAndLargeUntracked(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	created, err := createWorktree(t.Context(), home, main, "busy", false)
	if err != nil {
		t.Fatal(err)
	}
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	owner := session.BrowserActor(testBrowserEmail)
	running := session.SessionInfo{ID: "session-run", Directory: created.Path, WorktreeOf: main, Transport: "acp", ConversationState: "working", StartedBy: &owner}
	if err := session.UpsertSession(t.Context(), g.store.DB, running); err != nil {
		t.Fatal(err)
	}
	if err := g.park(t.Context(), created.Path); !errors.Is(err, errParkRunning) {
		t.Fatalf("running turn: %v", err)
	}
	if _, err := g.store.DB.ExecContext(t.Context(), "UPDATE sessions SET conversation_state='idle',ended_at=? WHERE id=?", session.SessionTimestamp(time.Now()), running.ID); err != nil {
		t.Fatal(err)
	}
	term := session.SessionInfo{ID: "session-term", Directory: created.Path, WorktreeOf: main, Transport: "shell", StartedBy: &owner}
	if err := session.UpsertSession(t.Context(), g.store.DB, term); err != nil {
		t.Fatal(err)
	}
	if err := g.park(t.Context(), created.Path); !errors.Is(err, errParkTerminal) {
		t.Fatalf("open terminal: %v", err)
	}
	if _, err := g.store.DB.ExecContext(t.Context(), "UPDATE sessions SET ended_at=? WHERE id=?", session.SessionTimestamp(time.Now()), term.ID); err != nil {
		t.Fatal(err)
	}
	big := filepath.Join(created.Path, "huge.bin")
	f, err := os.Create(big)
	if err != nil {
		t.Fatal(err)
	}
	if err := f.Truncate(maxParkUntrackedBytes + 1); err != nil {
		t.Fatal(err)
	}
	f.Close()
	if err := g.park(t.Context(), created.Path); !errors.Is(err, errParkTooLarge) {
		t.Fatalf("100 MB guard: %v", err)
	}
}

func TestRestoreWhenBranchMovedElsewhere(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })

	restoreDetached := func(t *testing.T, slug string, afterPark func(branch string)) {
		t.Helper()
		created, err := createWorktree(t.Context(), home, main, slug, false)
		if err != nil {
			t.Fatal(err)
		}
		write(t, filepath.Join(created.Path, "note.txt"), "park-me\n")
		info := session.SessionInfo{ID: "session-" + slug, Directory: created.Path, WorktreeOf: main, Transport: "acp", ConversationState: "idle", EndedAt: time.Now()}
		if err := session.UpsertSession(t.Context(), g.store.DB, info); err != nil {
			t.Fatal(err)
		}
		if err := g.park(t.Context(), created.Path); err != nil {
			t.Fatal(err)
		}
		afterPark(created.Branch)
		if err := g.restoreSessionWorktree(t.Context(), info); err != nil {
			t.Fatal(err)
		}
		if got, err := os.ReadFile(filepath.Join(created.Path, "note.txt")); err != nil || string(got) != "park-me\n" {
			t.Fatalf("restored note = %q %v", got, err)
		}
		head, _ := network.GitLine(t.Context(), created.Path, "rev-parse", "--abbrev-ref", "HEAD")
		if head != "HEAD" {
			t.Fatalf("expected detached HEAD, got %q", head)
		}
		if _, err := network.RunGit(t.Context(), network.GitTimeout, main, "show-ref", "--verify", "--quiet", parkRef(slug)); err == nil {
			t.Fatal("park ref should be deleted after restore")
		}
	}

	t.Run("checked out elsewhere", func(t *testing.T) {
		restoreDetached(t, "inuse", func(branch string) {
			git(t, main, "checkout", "-q", branch)
		})
		git(t, main, "checkout", "-q", "main")
	})

	t.Run("branch tip moved since parking", func(t *testing.T) {
		var parkedParent string
		restoreDetached(t, "moved", func(branch string) {
			ref := parkRef("moved")
			parkedParent, _ = network.GitLine(t.Context(), main, "rev-parse", ref+"^")
			git(t, main, "checkout", "-q", branch)
			write(t, filepath.Join(main, "later.md"), "after park\n")
			git(t, main, "add", "later.md")
			git(t, main, "commit", "-q", "-m", "move tip")
			git(t, main, "checkout", "-q", "main")
		})
		createdPath := filepath.Join(worktreesRoot(home), projectHash(mustTop(t, main)), "moved")
		detachedAt, _ := network.GitLine(t.Context(), createdPath, "rev-parse", "HEAD")
		if parkedParent == "" || detachedAt != parkedParent {
			t.Fatalf("detached at %q, want park parent %q", detachedAt, parkedParent)
		}
		if _, err := os.Stat(filepath.Join(createdPath, "later.md")); !os.IsNotExist(err) {
			t.Fatal("moved branch tip was laid under the park tree as a revert")
		}
	})
}

func mustTop(t *testing.T, dir string) string {
	t.Helper()
	top, err := network.GitLine(t.Context(), dir, "rev-parse", "--show-toplevel")
	if err != nil {
		t.Fatal(err)
	}
	return top
}

func TestCleanUpTable(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	if err := g.setNodeSetting(t.Context(), settingCleanAfter, "1d"); err != nil {
		t.Fatal(err)
	}
	// Clean merged → remove.
	mergedWT, err := createWorktree(t.Context(), home, main, "merged", false)
	if err != nil {
		t.Fatal(err)
	}
	git(t, main, "merge", "--no-ff", "--no-edit", "-q", mergedWT.Branch)
	// Dirty idle → park.
	dirty, err := createWorktree(t.Context(), home, main, "dirty", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(dirty.Path, "x.txt"), "x\n")
	old := time.Now().Add(-48 * time.Hour)
	_ = os.Chtimes(dirty.Path, old, old)
	_ = os.Chtimes(mergedWT.Path, old, old)
	// Running → keep.
	runningWT, err := createWorktree(t.Context(), home, main, "running", false)
	if err != nil {
		t.Fatal(err)
	}
	owner := session.BrowserActor(testBrowserEmail)
	if err := session.UpsertSession(t.Context(), g.store.DB, session.SessionInfo{
		ID: "session-running", Directory: runningWT.Path, WorktreeOf: main, Transport: "acp",
		ConversationState: "working", StartedBy: &owner, LastUsed: time.Now(),
	}); err != nil {
		t.Fatal(err)
	}
	result, err := g.cleanWorktrees(t.Context(), true)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(mergedWT.Path); !os.IsNotExist(err) {
		t.Fatal("merged worktree not removed")
	}
	if _, err := os.Stat(dirty.Path); !os.IsNotExist(err) {
		t.Fatal("dirty worktree not parked")
	}
	if _, err := network.GitLine(t.Context(), main, "rev-parse", "-q", "--verify", parkRef("dirty")); err != nil {
		t.Fatal("dirty park ref missing")
	}
	if _, err := os.Stat(runningWT.Path); err != nil {
		t.Fatal("running worktree was cleaned")
	}
	if result.Parked < 1 || result.Removed < 1 {
		t.Fatalf("clean result %+v", result)
	}
	// Orphan whose .git names a missing gitdir → delete folder.
	orphan := filepath.Join(worktreesRoot(home), "deadbeefdeadbeef", "orphan")
	if err := os.MkdirAll(orphan, 0o700); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(orphan, "leftover"), "x")
	write(t, filepath.Join(orphan, ".git"), "gitdir: "+filepath.Join(t.TempDir(), "gone.git")+"\n")
	if _, err := g.cleanWorktrees(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(orphan); !os.IsNotExist(err) {
		t.Fatal("orphan folder kept")
	}
}

func TestCleanKeepsWorktreeWhenMainLookupFailsButGitdirExists(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	created, err := createWorktree(t.Context(), home, main, "locked", false)
	if err != nil {
		t.Fatal(err)
	}
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	// Point the worktree at a real gitdir so worktreeGitdirMissing is false, but break the trust
	// check by rewriting .git to a different (existing) empty directory that is not a worktree.
	bogus := t.TempDir()
	if err := os.WriteFile(filepath.Join(created.Path, ".git"), []byte("gitdir: "+bogus+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-48 * time.Hour)
	_ = os.Chtimes(created.Path, old, old)
	if _, err := g.cleanWorktrees(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(created.Path); err != nil {
		t.Fatal("worktree deleted on a non-orphan main lookup failure")
	}
}

func TestCleanKeepsDetachedHeadWithUniqueCommits(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	created, err := createWorktree(t.Context(), home, main, "detach", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "only-here.md"), "unique\n")
	git(t, created.Path, "add", "only-here.md")
	git(t, created.Path, "commit", "-q", "-m", "unique")
	unique, _ := network.GitLine(t.Context(), created.Path, "rev-parse", "HEAD")
	git(t, created.Path, "checkout", "-q", "--detach", "HEAD")
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	old := time.Now().Add(-48 * time.Hour)
	_ = os.Chtimes(created.Path, old, old)
	if _, err := g.cleanWorktrees(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(created.Path); err != nil {
		t.Fatal("detached worktree was cleaned")
	}
	if head, _ := network.GitLine(t.Context(), created.Path, "rev-parse", "HEAD"); head != unique {
		t.Fatalf("HEAD moved from %s to %s", unique, head)
	}
	if _, err := network.GitLine(t.Context(), main, "rev-parse", "-q", "--verify", parkRef("detach")); err == nil {
		t.Fatal("detached worktree was parked")
	}
}

func TestRestoreKeepsParkRefWhenRootAlreadyExists(t *testing.T) {
	main := gitRepo(t)
	home := t.TempDir()
	created, err := createWorktree(t.Context(), home, main, "exists", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "note.txt"), "park-me\n")
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	info := session.SessionInfo{ID: "session-exists", Directory: created.Path, WorktreeOf: main, Transport: "acp", ConversationState: "idle", EndedAt: time.Now()}
	if err := g.park(t.Context(), created.Path); err != nil {
		t.Fatal(err)
	}
	ref := parkRef("exists")
	snap, err := network.GitLine(t.Context(), main, "rev-parse", ref)
	if err != nil || snap == "" {
		t.Fatal(err)
	}
	// Recreate an empty root without restoring, and point the session at a missing subfolder.
	if err := os.MkdirAll(created.Path, 0o700); err != nil {
		t.Fatal(err)
	}
	info.Directory = filepath.Join(created.Path, "missing-sub")
	if err := g.restoreSessionWorktree(t.Context(), info); err != nil {
		t.Fatal(err)
	}
	if got, err := network.GitLine(t.Context(), main, "rev-parse", "-q", "--verify", ref); err != nil || got != snap {
		t.Fatalf("park ref was deleted without restoring files: %q %v", got, err)
	}
	if _, err := os.Stat(filepath.Join(created.Path, "note.txt")); !os.IsNotExist(err) {
		t.Fatal("files appeared without a restore")
	}
}

func TestCleanProjectsKeepsUnsafeClones(t *testing.T) {
	home := t.TempDir()
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	if err := g.setNodeSetting(t.Context(), settingCleanAfter, "1d"); err != nil {
		t.Fatal(err)
	}
	clone := filepath.Join(projectsRoot(home), "app")
	if err := os.MkdirAll(filepath.Dir(clone), 0o700); err != nil {
		t.Fatal(err)
	}
	source := gitRepo(t)
	git(t, filepath.Dir(clone), "clone", "-q", source, "app")
	old := time.Now().Add(-48 * time.Hour)
	_ = os.Chtimes(clone, old, old)
	git(t, clone, "branch", "--unset-upstream")

	// No upstream → keep.
	if projectCloneRemovable(t.Context(), clone) {
		t.Fatal("clone with no upstream marked removable")
	}
	if _, err := g.cleanWorktrees(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(clone); err != nil {
		t.Fatal("clone without upstream was deleted")
	}

	// Dirty working tree → keep even with upstream.
	git(t, clone, "branch", "--set-upstream-to=origin/main", "main")
	write(t, filepath.Join(clone, "dirt.txt"), "x\n")
	if projectCloneRemovable(t.Context(), clone) {
		t.Fatal("dirty clone marked removable")
	}

	// Stash → keep.
	os.Remove(filepath.Join(clone, "dirt.txt"))
	write(t, filepath.Join(clone, "stashed.txt"), "s\n")
	git(t, clone, "add", "stashed.txt")
	git(t, clone, "stash", "push", "-q", "-m", "keep")
	if projectCloneRemovable(t.Context(), clone) {
		t.Fatal("clone with stash marked removable")
	}

	// agentpack ref → keep.
	git(t, clone, "stash", "clear")
	head, _ := network.GitLine(t.Context(), clone, "rev-parse", "HEAD")
	git(t, clone, "update-ref", "refs/agentpack/park/x", head)
	if projectCloneRemovable(t.Context(), clone) {
		t.Fatal("clone with agentpack ref marked removable")
	}

	// Upstream deleted on the remote ([gone]) → keep; those commits may exist nowhere else.
	git(t, clone, "update-ref", "-d", "refs/agentpack/park/x")
	git(t, clone, "checkout", "-q", "-b", "feature")
	write(t, filepath.Join(clone, "feat.txt"), "f\n")
	git(t, clone, "add", "feat.txt")
	git(t, clone, "commit", "-q", "-m", "feature")
	git(t, clone, "push", "-q", "-u", "origin", "feature")
	git(t, source, "branch", "-D", "feature")
	git(t, clone, "fetch", "-q", "--prune", "origin")
	if projectCloneRemovable(t.Context(), clone) {
		t.Fatal("clone with [gone] upstream marked removable")
	}
}
