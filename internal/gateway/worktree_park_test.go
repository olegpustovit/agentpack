package gateway

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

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
	if oid, err := gitLine(t.Context(), main, "rev-parse", "-q", "--verify", ref); err != nil || oid == "" {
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
	if _, err := gitLine(t.Context(), main, "rev-parse", "-q", "--verify", ref); err == nil {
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
	created, err := createWorktree(t.Context(), home, main, "moved", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "note.txt"), "park-me\n")
	g, _ := identityGateway(t, home, func(_ context.Context, info session.SessionInfo, _ string) (string, error) { return info.ID, nil })
	info := session.SessionInfo{ID: "session-moved", Directory: created.Path, WorktreeOf: main, Transport: "acp", ConversationState: "idle", EndedAt: time.Now()}
	if err := session.UpsertSession(t.Context(), g.store.DB, info); err != nil {
		t.Fatal(err)
	}
	if err := g.park(t.Context(), created.Path); err != nil {
		t.Fatal(err)
	}
	// Check the branch out in the main folder so restore must detach.
	git(t, main, "checkout", "-q", created.Branch)
	if err := g.restoreSessionWorktree(t.Context(), info); err != nil {
		t.Fatal(err)
	}
	if got, err := os.ReadFile(filepath.Join(created.Path, "note.txt")); err != nil || string(got) != "park-me\n" {
		t.Fatalf("restored note = %q %v", got, err)
	}
	head, _ := gitLine(t.Context(), created.Path, "rev-parse", "--abbrev-ref", "HEAD")
	if head != "HEAD" {
		t.Fatalf("expected detached HEAD, got %q", head)
	}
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
	if _, err := gitLine(t.Context(), main, "rev-parse", "-q", "--verify", parkRef("dirty")); err != nil {
		t.Fatal("dirty park ref missing")
	}
	if _, err := os.Stat(runningWT.Path); err != nil {
		t.Fatal("running worktree was cleaned")
	}
	if result.Parked < 1 || result.Removed < 1 {
		t.Fatalf("clean result %+v", result)
	}
	// Orphan with no open chat → delete folder.
	orphan := filepath.Join(worktreesRoot(home), "deadbeefdeadbeef", "orphan")
	if err := os.MkdirAll(orphan, 0o700); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(orphan, "leftover"), "x")
	if _, err := g.cleanWorktrees(t.Context(), true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(orphan); !os.IsNotExist(err) {
		t.Fatal("orphan folder kept")
	}
}
