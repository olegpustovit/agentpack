package gateway

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

// movePair is two gateways in temporary homes that reach each other the way ServePeer would let them.
type movePair struct {
	a, b         *Gateway
	aHome, bHome string
	aID, bID     string
	fullRequests atomic.Int32
	breakFull    atomic.Bool
}

func newMovePair(t *testing.T) *movePair {
	t.Helper()
	t.Setenv("HOME", t.TempDir()) // found-folder discovery must not scan the real home
	p := &movePair{}
	p.a, p.aHome = startCredentialGateway(t)
	p.b, p.bHome = startCredentialGateway(t)
	// Git reports canonical paths, including the long form of Windows temp paths.
	for _, home := range []*string{&p.aHome, &p.bHome} {
		canonical, err := filepath.EvalSymlinks(*home)
		if err != nil {
			t.Fatal(err)
		}
		*home = canonical
	}
	p.a.options.Home, p.b.options.Home = p.aHome, p.bHome
	var err error
	if p.aID, err = p.a.store.NodeID(t.Context()); err != nil {
		t.Fatal(err)
	}
	if p.bID, err = p.b.store.NodeID(t.Context()); err != nil {
		t.Fatal(err)
	}
	p.a.options.Library.Store, p.b.options.Library.Store = replicaStore(t), replicaStore(t)
	if err := p.a.options.Library.Store.EnrollPeer(p.bID); err != nil {
		t.Fatal(err)
	}
	if err := p.b.options.Library.Store.EnrollPeer(p.aID); err != nil {
		t.Fatal(err)
	}
	listener := func(g *Gateway, from string) *url.URL {
		server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Query().Get("full") == "1" {
				p.fullRequests.Add(1)
				if p.breakFull.Load() {
					w.Header().Set("Content-Length", "1000")
					_, _ = w.Write([]byte("# v2 git bundle\n"))
					return
				}
			}
			account := r.Header.Get("X-Agentpack-User")
			actor := session.Actor{Kind: "peer", User: account, Account: account != "", StableNodeID: from}
			r = r.Clone(session.WithActor(context.WithValue(r.Context(), replicaPeerKey{}, from), actor))
			r.Header.Set("Authorization", "Bearer "+g.local.Secret)
			r.Host = g.origin.Host
			g.Handler().ServeHTTP(w, r)
		}))
		t.Cleanup(server.Close)
		target, _ := url.Parse(server.URL)
		return target
	}
	toA, toB := listener(p.a, p.bID), listener(p.b, p.aID)
	p.a.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, p.bID, toB) }
	p.b.moveTarget = func(_ context.Context, node string) (*url.URL, error) { return pick(node, p.aID, toA) }
	return p
}

func pick(node, want string, target *url.URL) (*url.URL, error) {
	if node != want {
		return nil, os.ErrNotExist
	}
	return target, nil
}

// chat records a stopped chat of the owner on A.
func (p *movePair) chat(t *testing.T, id, dir, worktreeOf string) {
	t.Helper()
	owner := session.BrowserActor(testBrowserEmail)
	info := session.SessionInfo{ID: id, Directory: dir, WorktreeOf: worktreeOf, Harness: "claude", Transport: "acp", AgentSessionID: "native", StartedBy: &owner, LastUsed: time.Now()}
	if err := session.UpsertSession(t.Context(), p.a.store.DB, info); err != nil {
		t.Fatal(err)
	}
	if _, err := p.a.store.DB.Exec("UPDATE sessions SET ended_at=?,conversation_state='idle' WHERE id=?", session.SessionTimestamp(time.Now()), id); err != nil {
		t.Fatal(err)
	}
}

// move starts the move on A and waits until B has answered it.
func (p *movePair) move(t *testing.T, id string) {
	t.Helper()
	if err := p.a.startMove(t.Context(), id, p.bID, testBrowserEmail); err != nil {
		t.Fatal(err)
	}
	p.b.starting.Wait()
}

func (p *movePair) row(t *testing.T, id string) session.SessionInfo {
	t.Helper()
	info, err := session.StoredSession(t.Context(), p.a.store.Reader, id)
	if err != nil {
		t.Fatal(err)
	}
	return info
}

// notices are the codes and descriptions of the chat's notices on A, oldest first.
func (p *movePair) notices(t *testing.T, id string) (codes []string, last map[string]any) {
	t.Helper()
	rows, err := p.a.store.Reader.Query("SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq", id)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	for rows.Next() {
		var body string
		var entry struct {
			Kind    string         `json:"kind"`
			Payload map[string]any `json:"payload"`
		}
		if err := rows.Scan(&body); err != nil || json.Unmarshal([]byte(body), &entry) != nil {
			t.Fatal(err)
		}
		if code, ok := entry.Payload["code"].(string); ok && entry.Kind == "notice" {
			codes, last = append(codes, code), entry.Payload
		}
	}
	return codes, last
}

// moveRepo is a repository whose origin is a bare repository beside it.
func moveRepo(t *testing.T) (main, origin string) {
	t.Helper()
	main = gitRepo(t)
	origin = filepath.Join(t.TempDir(), "origin.git")
	git(t, main, "clone", "--bare", "-q", main, origin)
	git(t, main, "remote", "add", "origin", origin)
	git(t, main, "fetch", "-q", "origin")
	git(t, main, "remote", "set-head", "origin", "main")
	return main, origin
}

func fileIs(t *testing.T, path, want string) {
	t.Helper()
	if got, err := os.ReadFile(path); err != nil || string(got) != want {
		t.Errorf("%s = %q, %v; want %q", filepath.Base(path), got, err, want)
	}
}

func refExists(t *testing.T, repo, ref string) bool {
	t.Helper()
	_, err := network.GitLine(t.Context(), repo, "rev-parse", "-q", "--verify", ref)
	return err == nil
}

func TestMoveReusesCheckoutWhenSourceAliasIsUnknownLocally(t *testing.T) {
	main := gitRepo(t)
	git(t, main, "remote", "add", "origin", "https://github.com/acme/tool.git")
	t.Setenv("GIT_ALLOW_PROTOCOL", "file")
	home := t.TempDir()
	g, _ := identityGateway(t, home, nil)
	if err := remember(home, session.SessionInfo{Directory: main, Harness: "codex"}); err != nil {
		t.Fatal(err)
	}
	got, fromBundle, err := g.moveProject(t.Context(), moveOffer{
		Origin: "git@source-only-alias:acme/tool.git", OriginKey: "github.com/acme/tool", Name: "tool",
	}, native.GitHubToken{})
	if err != nil || filepath.Clean(got) != filepath.Clean(main) || fromBundle {
		t.Fatalf("move reused %q, want %q (%v)", got, main, err)
	}
}

func TestMoveUsesTheAccountsSavedGitHubIdentity(t *testing.T) {
	p := newMovePair(t)
	ctx := t.Context()
	const token = "fixture-github-token"
	_, err := p.b.CreateGitIdentity(ctx, testBrowserEmail, GitIdentityInput{Name: "Octo", Email: "octo@example.com"}, native.GitIdentitySecret{GHLogin: "octo", GHToken: native.NewGitHubToken(token)})
	if err != nil {
		t.Fatal(err)
	}
	offer := moveOffer{ID: "session-token", Origin: "https://github.com/octo/private.git"}
	if got, err := p.b.moveGitHubToken(ctx, p.aID, testBrowserEmail, offer); got.Digest() != native.NewGitHubToken(token).Digest() || err != nil {
		t.Fatalf("saved account token selected: %t, %v", got.Digest() == native.NewGitHubToken(token).Digest(), err)
	}
	if got, err := p.b.moveGitHubToken(ctx, p.aID, "other@example.com", offer); got.Valid() || err != nil {
		t.Fatalf("other account received a token: %t, %v", got.Valid(), err)
	}
	offer.Origin = "https://github.example.com/octo/private.git"
	if got, err := p.b.moveGitHubToken(ctx, p.aID, testBrowserEmail, offer); got.Valid() || err != nil {
		t.Fatalf("other host received a token: %t, %v", got.Valid(), err)
	}
}

func TestMoveWorktreeChatToAMachineWithTheProject(t *testing.T) {
	p := newMovePair(t)
	main, origin := moveRepo(t)
	write(t, filepath.Join(main, ".env"), "TOKEN=1\n")
	created, err := createWorktree(t.Context(), p.aHome, main, "feat", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "feature.txt"), "feature\n")
	git(t, created.Path, "add", "feature.txt")
	git(t, created.Path, "commit", "-q", "-m", "feature")
	write(t, filepath.Join(created.Path, "README.md"), "edited\n")
	write(t, filepath.Join(created.Path, "untracked.txt"), "new\n")
	project := filepath.Join(p.bHome, "projects", "proj")
	git(t, p.bHome, "clone", "-q", origin, project)
	if err := p.a.store.Mesh().Publish(t.Context(), "alpha", "test"); err != nil {
		t.Fatal(err)
	}
	p.chat(t, "session-move1", created.Path, main)

	// Through the route, as the browser calls it.
	request := httptest.NewRequest(http.MethodPost, p.a.origin.String()+"/api/sessions/session-move1/move", strings.NewReader(`{"to":"`+p.bID+`"}`))
	request.Header.Set("Authorization", "Bearer "+p.a.local.Secret)
	response := httptest.NewRecorder()
	p.a.Handler().ServeHTTP(response, request)
	if response.Code != http.StatusOK {
		t.Fatalf("move: %d %s", response.Code, response.Body)
	}
	p.b.starting.Wait()

	row := p.row(t, "session-move1")
	if row.NodeID != p.bID || row.AgentSessionID != "" || row.WorktreeOf != project || !insideWorktrees(p.bHome, row.Directory) || row.FolderID == "" {
		t.Fatalf("row after the move: %+v", row)
	}
	for file, want := range map[string]string{"feature.txt": "feature\n", "README.md": "edited\n", "untracked.txt": "new\n", ".env": "TOKEN=1\n"} {
		fileIs(t, filepath.Join(row.Directory, file), want)
	}
	if branch := git(t, row.Directory, "symbolic-ref", "--short", "HEAD"); branch != "ap/feat" {
		t.Errorf("branch %q", branch)
	}
	codes, moved := p.notices(t, "session-move1")
	if strings.Join(codes, ",") != "moving,moved" || moved["title"] != "Moved from alpha to "+p.bID || moved["description"] != "ap/feat · 1 commit · 3 changed files" || moved["severity"] != "info" {
		t.Errorf("notices %v %v", codes, moved)
	}
	if _, err := os.Stat(created.Path); !os.IsNotExist(err) {
		t.Errorf("A kept its worktree: %v", err)
	}
	for _, ref := range []string{moveRefPrefix + "session-move1", incomingRefPrefix + "session-move1"} {
		if refExists(t, main, ref) || refExists(t, project, ref) {
			t.Errorf("%s was left behind", ref)
		}
	}
	for _, home := range []string{p.aHome, p.bHome} {
		if left, _ := os.ReadDir(filepath.Join(home, "moves")); len(left) != 0 {
			t.Errorf("%s/moves still holds %d files", filepath.Base(home), len(left))
		}
	}
}

func TestMoveMainFolderChatCopiesItsChangesAndKeepsThem(t *testing.T) {
	p := newMovePair(t)
	main, origin := moveRepo(t)
	write(t, filepath.Join(main, "README.md"), "edited\n")
	write(t, filepath.Join(main, "untracked.txt"), "new\n")
	project := filepath.Join(p.bHome, "projects", "proj")
	git(t, p.bHome, "clone", "-q", origin, project)
	p.chat(t, "session-move2", main, "")
	before := git(t, main, "status", "--porcelain")

	p.move(t, "session-move2")

	row := p.row(t, "session-move2")
	if row.NodeID != p.bID || row.WorktreeOf != project {
		t.Fatalf("row after the move: %+v", row)
	}
	fileIs(t, filepath.Join(row.Directory, "README.md"), "edited\n")
	fileIs(t, filepath.Join(row.Directory, "untracked.txt"), "new\n")
	if after := git(t, main, "status", "--porcelain"); after != before {
		t.Errorf("A's folder changed: %q -> %q", before, after)
	}
	fileIs(t, filepath.Join(main, "README.md"), "edited\n")
	if git(t, project, "status", "--porcelain") != "" {
		t.Error("the project's own folder was touched")
	}
}

func TestMoveRepositoryBeforeItsFirstCommit(t *testing.T) {
	for _, name := range []string{"files", "empty folder"} {
		t.Run(name, func(t *testing.T) {
			p := newMovePair(t)
			main := emptyGitRepo(t)
			dir := filepath.Join(main, "draft")
			if err := os.Mkdir(dir, 0o755); err != nil {
				t.Fatal(err)
			}
			if name == "files" {
				write(t, filepath.Join(dir, "staged.txt"), "staged\n")
				write(t, filepath.Join(main, ".gitignore"), "staged.txt\nignored.txt\n")
				git(t, main, "add", "-f", "draft/staged.txt")
				write(t, filepath.Join(dir, "ignored.txt"), "ignored\n")
				write(t, filepath.Join(dir, "untracked.txt"), "untracked\n")
			}
			before := git(t, main, "status", "--porcelain")
			p.chat(t, "session-unborn", dir, "")
			p.move(t, "session-unborn")

			row := p.row(t, "session-unborn")
			codes, last := p.notices(t, "session-unborn")
			description, _ := last["description"].(string)
			if row.NodeID != p.bID || filepath.Base(row.Directory) != "draft" || !strings.Contains(description, "0 commits") {
				t.Fatalf("move to %q on %q: %v %v", row.Directory, row.NodeID, codes, last)
			}
			if name == "files" {
				fileIs(t, filepath.Join(row.Directory, "staged.txt"), "staged\n")
				fileIs(t, filepath.Join(row.Directory, "untracked.txt"), "untracked\n")
				if _, err := os.Stat(filepath.Join(row.Directory, "ignored.txt")); !os.IsNotExist(err) {
					t.Fatalf("ignored file on destination: %v", err)
				}
			} else {
				if err := p.b.park(t.Context(), row.Directory); err != nil {
					t.Fatal(err)
				}
				if err := p.b.restoreSessionWorktree(t.Context(), row); err != nil {
					t.Fatal(err)
				}
				if _, err := network.FolderIdentity(row.Directory); err != nil {
					t.Fatal(err)
				}
			}
			if refExists(t, main, "HEAD") || git(t, main, "status", "--porcelain") != before || refExists(t, main, moveRefPrefix+"session-unborn") {
				t.Fatal("move changed the source branch, index, or worktree, or left its temporary ref")
			}
		})
	}
}

func TestMoveClonesTheProjectOnATargetWithoutIt(t *testing.T) {
	p := newMovePair(t)
	main, origin := moveRepo(t)
	write(t, filepath.Join(main, "README.md"), "edited\n")
	p.chat(t, "session-move3", main, "")

	p.move(t, "session-move3")

	row := p.row(t, "session-move3")
	clone := filepath.Join(p.bHome, "projects", worktreeSlug(filepath.Base(main)))
	if row.NodeID != p.bID || row.WorktreeOf != clone {
		t.Fatalf("row %+v, want a clone at %s", row, clone)
	}
	if remote := git(t, clone, "remote", "get-url", "origin"); remote != origin {
		t.Errorf("clone's origin %q", remote)
	}
	fileIs(t, filepath.Join(row.Directory, "README.md"), "edited\n")
}

func TestMoveClonesFromTheSourceBundleWhenGitHubIsUnavailable(t *testing.T) {
	p := newMovePair(t)
	main, _ := moveRepo(t)
	write(t, filepath.Join(main, "committed.txt"), "commit ahead of origin\n")
	git(t, main, "add", "committed.txt")
	git(t, main, "commit", "-qm", "second")
	head := git(t, main, "rev-parse", "HEAD")
	const origin = "https://github.com/acme/private.git"
	git(t, main, "remote", "set-url", "origin", origin)
	t.Setenv("GIT_ALLOW_PROTOCOL", "file") // Reject HTTPS without depending on the network.
	write(t, filepath.Join(main, "README.md"), "edited")
	p.chat(t, "session-move-private", main, "")

	p.move(t, "session-move-private")

	row := p.row(t, "session-move-private")
	if row.NodeID != p.bID || p.fullRequests.Load() != 1 {
		codes, notice := p.notices(t, "session-move-private")
		t.Fatalf("handover=%t, full bundles=%d, notices=%v %v", row.NodeID == p.bID, p.fullRequests.Load(), codes, notice)
	}
	fileIs(t, filepath.Join(row.Directory, "README.md"), "edited")
	fileIs(t, filepath.Join(row.Directory, "committed.txt"), "commit ahead of origin\n")
	if got := git(t, row.Directory, "rev-list", "--count", "HEAD"); got != "2" || git(t, row.Directory, "rev-parse", "HEAD") != head {
		t.Fatalf("restored worktree has %s commits and must be at %s", got, head)
	}
	if remote := git(t, row.WorktreeOf, "remote", "get-url", "origin"); remote != origin {
		t.Errorf("the restored project's origin is %q, want %q", remote, origin)
	}
}

func TestMoveBundleCarriesCommittedAndUncommittedLFSObjects(t *testing.T) {
	p := newMovePair(t)
	main := gitRepo(t)
	if _, err := network.RunGit(t.Context(), network.GitTimeout, main, "lfs", "version"); err != nil {
		t.Skip("git lfs is not installed")
	}
	t.Setenv("GIT_CONFIG_GLOBAL", filepath.Join(t.TempDir(), "gitconfig"))
	git(t, main, "lfs", "install", "--skip-repo")
	git(t, main, "config", "lfs.storage", filepath.Join(t.TempDir(), "lfs-cache"))
	git(t, main, "lfs", "track", "*.bin")
	write(t, filepath.Join(main, "data.bin"), "committed large-object content\n")
	git(t, main, "add", "--", ".gitattributes", "data.bin")
	git(t, main, "commit", "-qm", "LFS fixture")
	if pointer := git(t, main, "show", "HEAD:data.bin"); !strings.Contains(pointer, "oid sha256:") {
		t.Fatalf("expected an LFS pointer, got %q", pointer)
	}
	write(t, filepath.Join(main, "data.bin"), "edited large-object content\n")
	const id = "session-move-lfs"
	p.chat(t, id, main, "")
	p.move(t, id)
	row := p.row(t, id)
	if row.NodeID != p.bID {
		codes, notice := p.notices(t, id)
		t.Fatalf("chat did not move: %v %v", codes, notice)
	}
	fileIs(t, filepath.Join(row.WorktreeOf, "data.bin"), "committed large-object content\n")
	fileIs(t, filepath.Join(row.Directory, "data.bin"), "edited large-object content\n")
	fileIs(t, filepath.Join(main, "data.bin"), "edited large-object content\n")
}

func TestMoveInterruptedFullBundleLeavesTheChatOnTheSource(t *testing.T) {
	p := newMovePair(t)
	main, _ := moveRepo(t)
	git(t, main, "remote", "set-url", "origin", "https://github.com/acme/private.git")
	t.Setenv("GIT_ALLOW_PROTOCOL", "file")
	p.chat(t, "session-move-interrupted", main, "")
	p.breakFull.Store(true)
	p.move(t, "session-move-interrupted")

	codes, notice := p.notices(t, "session-move-interrupted")
	if row := p.row(t, "session-move-interrupted"); row.NodeID != p.aID || p.fullRequests.Load() != 1 || strings.Join(codes, ",") != "moving,move_failed" {
		t.Fatalf("owner=%s, full bundles=%d, notices=%v %v", row.NodeID, p.fullRequests.Load(), codes, notice)
	}
	p.breakFull.Store(false)
	p.move(t, "session-move-interrupted")
	if row := p.row(t, "session-move-interrupted"); row.NodeID != p.bID {
		t.Fatal("retry did not hand over the chat")
	}
}

func TestMoveRepositoryWithoutOriginSendsTheWholeHistory(t *testing.T) {
	p := newMovePair(t)
	main := gitRepo(t)
	write(t, filepath.Join(main, "second.txt"), "2\n")
	git(t, main, "add", "-A")
	git(t, main, "commit", "-q", "-m", "second")
	p.chat(t, "session-move4", main, "")

	p.move(t, "session-move4")

	row := p.row(t, "session-move4")
	if row.NodeID != p.bID {
		t.Fatalf("row %+v", row)
	}
	fileIs(t, filepath.Join(row.Directory, "second.txt"), "2\n")
	if count := git(t, row.Directory, "rev-list", "--count", "HEAD"); count != "2" {
		t.Errorf("history has %s commits, want 2", count)
	}
	if head := git(t, row.WorktreeOf, "rev-parse", "HEAD"); head == "" {
		t.Error("the project made from the bundle has no commit")
	}
	if p.fullRequests.Load() != 0 {
		t.Error("a bundle that is already whole was asked for again")
	}
}

func TestMoveMissingPrerequisitesFallBackToTheFullBundle(t *testing.T) {
	p := newMovePair(t)
	main, origin := moveRepo(t)
	project := filepath.Join(p.bHome, "projects", "proj")
	git(t, p.bHome, "clone", "-q", origin, project)
	// A commit origin's remote-tracking branch names but origin never received: B cannot fetch it.
	write(t, filepath.Join(main, "base.txt"), "base\n")
	git(t, main, "add", "base.txt")
	git(t, main, "commit", "-q", "-m", "unpublished base")
	git(t, main, "update-ref", "refs/remotes/origin/main", "HEAD")
	created, err := createWorktree(t.Context(), p.aHome, main, "deep", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "tip.txt"), "tip\n")
	git(t, created.Path, "add", "tip.txt")
	git(t, created.Path, "commit", "-q", "-m", "tip")
	p.chat(t, "session-move5", created.Path, main)

	p.move(t, "session-move5")

	row := p.row(t, "session-move5")
	if row.NodeID != p.bID || p.fullRequests.Load() != 1 {
		t.Fatalf("row %+v after %d full-bundle requests", row, p.fullRequests.Load())
	}
	fileIs(t, filepath.Join(row.Directory, "base.txt"), "base\n")
	fileIs(t, filepath.Join(row.Directory, "tip.txt"), "tip\n")
}

func TestMoveFailureOnTheTargetLeavesTheChatOnTheSource(t *testing.T) {
	p := newMovePair(t)
	main, _ := moveRepo(t)
	created, err := createWorktree(t.Context(), p.aHome, main, "stay", false)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(created.Path, "work.txt"), "work\n")
	p.chat(t, "session-move6", created.Path, main)
	write(t, filepath.Join(p.bHome, "projects"), "cannot create a checkout here")

	p.move(t, "session-move6")

	row := p.row(t, "session-move6")
	if row.NodeID != p.aID || row.Directory != created.Path || row.AgentSessionID != "native" {
		t.Fatalf("the chat left A: %+v", row)
	}
	codes, failed := p.notices(t, "session-move6")
	if strings.Join(codes, ",") != "moving,move_failed" || failed["title"] != "Couldn't move to "+p.bID || failed["description"] == "" || failed["severity"] != "error" {
		t.Errorf("notices %v %v", codes, failed)
	}
	fileIs(t, filepath.Join(created.Path, "work.txt"), "work\n")
	if refExists(t, main, moveRefPrefix+"session-move6") {
		t.Error("the snapshot ref was left behind")
	}
	if left, _ := os.ReadDir(filepath.Join(p.aHome, "moves")); len(left) != 0 {
		t.Errorf("A's bundle was left behind: %d files", len(left))
	}
	if _, loaded := p.a.moveOut.Load("session-move6"); loaded {
		t.Error("A still holds the move")
	}
}

func TestMoveAbortsWhenTheChatGetsAnEventBeforeTheHandover(t *testing.T) {
	p := newMovePair(t)
	main, origin := moveRepo(t)
	created, err := createWorktree(t.Context(), p.aHome, main, "race", false)
	if err != nil {
		t.Fatal(err)
	}
	git(t, p.bHome, "clone", "-q", origin, filepath.Join(p.bHome, "projects", "proj"))
	p.chat(t, "session-move7", created.Path, main)

	st, err := p.a.stopForMove(t.Context(), "session-move7", p.bID, testBrowserEmail)
	if err != nil {
		t.Fatal(err)
	}
	if err := p.a.bundleMove(t.Context(), st); err != nil {
		t.Fatal(err)
	}
	// The person writes to the chat while B is still checking out.
	if _, err := p.a.store.DB.Exec("UPDATE sessions SET last_seq=last_seq+1 WHERE id=?", "session-move7"); err != nil {
		t.Fatal(err)
	}
	if err := p.a.offerMove(t.Context(), st); err != nil {
		t.Fatal(err)
	}
	p.b.starting.Wait()

	row := p.row(t, "session-move7")
	if row.NodeID != p.aID || row.Directory != created.Path {
		t.Fatalf("the handover went through: %+v", row)
	}
	if codes, _ := p.notices(t, "session-move7"); strings.Contains(strings.Join(codes, ","), "moved") {
		t.Errorf("notices %v", codes)
	}
	if _, err := os.Stat(created.Path); err != nil {
		t.Errorf("A parked a worktree it still owns: %v", err)
	}
	if refExists(t, main, moveRefPrefix+"session-move7") {
		t.Error("the snapshot ref was left behind")
	}
}

func TestMoveRefersOnlyToChatsThatCanMove(t *testing.T) {
	p := newMovePair(t)
	main, _ := moveRepo(t)
	p.chat(t, "session-move8", main, "")
	for name, run := range map[string]func() error{
		"this machine":    func() error { return p.a.startMove(t.Context(), "session-move8", p.aID, testBrowserEmail) },
		"an unknown peer": func() error { return p.a.startMove(t.Context(), "session-move8", "stranger", testBrowserEmail) },
		"no account":      func() error { return p.a.startMove(t.Context(), "session-move8", p.bID, "") },
	} {
		if err := run(); err == nil {
			t.Errorf("%s: moved", name)
		}
	}
	if codes, _ := p.notices(t, "session-move8"); len(codes) != 0 {
		t.Errorf("a refused move wrote %v", codes)
	}
}

func TestProjectCheckoutLookupUsesConfigWithoutGit(t *testing.T) {
	home := folderTestHome(t)
	g, _ := identityGateway(t, folderFixture(t, home, "data"), nil)
	dir := folderFixture(t, home, "projects", "tool")
	dir, err := filepath.EvalSymlinks(dir)
	if err != nil {
		t.Fatal(err)
	}
	git(t, dir, "init", "-q")
	git(t, dir, "remote", "add", "origin", "https://github.com/acme/tool.git")
	if _, err := g.foundFolders(t.Context()); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", t.TempDir())
	projects := projectsRoot(g.options.Home)
	for range 2 {
		if path, ok := g.projectWithOrigin(t.Context(), "github.com/acme/tool", projects); !ok || path != dir {
			t.Fatalf("checkout = %q, %t", path, ok)
		}
	}
	// The discovery cache lists candidate folders, while their current config determines the match.
	if err := os.WriteFile(filepath.Join(dir, ".git", "config"), []byte("[remote \"origin\"]\n\turl = https://github.com/acme/new.git\n"), 0600); err != nil {
		t.Fatal(err)
	}
	if path, ok := g.projectWithOrigin(t.Context(), "github.com/acme/new", projects); !ok || path != dir {
		t.Fatalf("updated checkout = %q, %t", path, ok)
	}
}

func TestNormalizeOrigin(t *testing.T) {
	same := []string{
		"https://github.com/Acme/Tool.git", "https://user:token@github.com/acme/tool", "git@github.com:acme/tool.git",
		"ssh://git@github.com:22/acme/tool.git/", "HTTPS://GitHub.com/acme/tool/",
		"ssh://git@ssh.github.com:443/Acme/Tool.GIT",
	}
	for _, raw := range same {
		if got := network.NormalizeProjectOrigin(raw); got != "github.com/acme/tool" {
			t.Errorf("%q -> %q", raw, got)
		}
	}
	local := filepath.Join(t.TempDir(), "tool.git")
	for raw, want := range map[string]string{
		"file:///srv/git/tool.git": "file:///srv/git/tool", local: "file://" + strings.TrimSuffix(filepath.ToSlash(local), ".git"), "": "", "../tool.git": "", "https://user:token@github.com:invalid/acme/tool": "",
	} {
		if got := network.NormalizeProjectOrigin(raw); got != want {
			t.Errorf("%q -> %q, want %q", raw, got, want)
		}
	}
	for raw, want := range map[string]string{
		"https://user:token@github.com/acme/tool.git": "https://github.com/acme/tool.git",
		"ssh://git:secret@host/acme/tool.git":         "ssh://git@host/acme/tool.git",
		"git@github.com:acme/tool.git":                "git@github.com:acme/tool.git",
		local:                                         local,
		"../tool.git":                                 "",
	} {
		if got := cloneURL(raw); got != want {
			t.Errorf("cloneURL(%q) = %q, want %q", raw, got, want)
		}
	}
}

func TestCleanMoveRefsPreservesInFlightMoves(t *testing.T) {
	main := gitRepo(t)
	g, _ := identityGateway(t, t.TempDir(), nil)
	tree := git(t, main, "rev-parse", "HEAD^{tree}")
	head := git(t, main, "rev-parse", "HEAD")
	commit := func(date string) string {
		out, err := network.RunGitEnv(t.Context(), network.GitTimeout, main, []string{"GIT_COMMITTER_DATE=" + date}, "commit-tree", tree, "-p", head, "-m", "agentpack")
		if err != nil {
			t.Fatal(err)
		}
		return strings.TrimSpace(out)
	}
	now := time.Now()
	old := commit(now.Add(-48 * time.Hour).Format(time.RFC3339))
	git(t, main, "update-ref", moveRefPrefix+"old", old)
	git(t, main, "update-ref", incomingRefPrefix+"old", old)
	const outbound = "session-outbound"
	const inbound = "session-inbound"
	git(t, main, "update-ref", moveRefPrefix+outbound, old)
	git(t, main, "update-ref", incomingRefPrefix+inbound, old)
	g.moveOut.Store(outbound, &moveOut{id: outbound})
	g.moveIn.Store(inbound, struct{}{})
	git(t, main, "update-ref", moveRefPrefix+"fresh", commit(now.Add(-time.Hour).Format(time.RFC3339)))

	sessions := []session.SessionInfo{{ID: "session-x", Directory: main}}
	g.cleanMoveRefs(t.Context(), sessions, now)

	if refExists(t, main, moveRefPrefix+"old") || refExists(t, main, incomingRefPrefix+"old") || !refExists(t, main, moveRefPrefix+"fresh") {
		t.Error("the sweep kept an abandoned ref or deleted a fresh one")
	}
	if !refExists(t, main, moveRefPrefix+outbound) || !refExists(t, main, incomingRefPrefix+inbound) {
		t.Error("the sweep deleted a live move ref")
	}
	g.moveOut.Delete(outbound)
	g.moveIn.Delete(inbound)
	g.cleanMoveRefs(t.Context(), sessions, now)
	if refExists(t, main, moveRefPrefix+outbound) || refExists(t, main, incomingRefPrefix+inbound) {
		t.Error("the sweep kept a ref after the move released it")
	}
}
