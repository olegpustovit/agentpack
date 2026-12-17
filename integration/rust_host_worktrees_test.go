package integration

import (
	"crypto/sha256"
	"encoding/hex"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
)

func TestRustWorktreesGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	if runtime.GOOS == "windows" {
		t.Skip("shared managed gateway fixture checks Unix file modes")
	}
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	root := t.TempDir()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	git := func(dir string, args ...string) string {
		t.Helper()
		command := exec.Command("git", append([]string{"-C", dir, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.com", "-c", "init.defaultBranch=main"}, args...)...)
		out, err := command.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	main := filepath.Join(root, "repo")
	if err := os.MkdirAll(main, 0700); err != nil {
		t.Fatal(err)
	}
	git(main, "init")
	if err := os.WriteFile(filepath.Join(main, "README"), []byte("fixture\n"), 0600); err != nil {
		t.Fatal(err)
	}
	git(main, "add", "README")
	git(main, "commit", "-m", "first")
	top := git(main, "rev-parse", "--show-toplevel")
	sum := sha256.Sum256([]byte(top))
	workspace := filepath.Join(root, "ws")
	parent := filepath.Join(workspace, "worktrees", hex.EncodeToString(sum[:8]))
	worktree := func(slug string, edit bool) string {
		path := filepath.Join(parent, slug)
		git(main, "worktree", "add", "-b", "ap/"+slug, path)
		if edit {
			if err := os.WriteFile(filepath.Join(path, "README"), []byte("changed\n"), 0600); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(path, "new.txt"), []byte("new\n"), 0600); err != nil {
				t.Fatal(err)
			}
		}
		return path
	}
	busy, dirty := worktree("busy", false), worktree("dirty", true)
	removable := []string{worktree("go-clean", false), worktree("rust-clean", false)}
	closing := []string{worktree("go-close", false), worktree("rust-close", false)}
	pushing := []string{worktree("go-push", false), worktree("rust-push", false)}
	committing := []string{worktree("go-commit", false), worktree("rust-commit", false)}
	detached := filepath.Join(parent, "detached")
	git(main, "worktree", "add", "--detach", detached)
	remote := filepath.Join(root, "remote.git")
	git(root, "init", "--bare", remote)
	git(main, "remote", "add", "origin", remote)
	orphan := filepath.Join(parent, "orphan")
	if err := os.MkdirAll(orphan, 0700); err != nil {
		t.Fatal(err)
	}
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "fixture-worktree-node")
	store := openCrewThreadStore(t, goHome)
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	identity, err := network.FolderIdentity(main)
	if err != nil {
		t.Fatal(err)
	}
	for i, row := range []struct{ id, dir, of string }{
		{"session-worktree-main", main, ""},
		{"session-worktree-busy", busy, main},
		{"session-worktree-dirty", filepath.Join(dirty), main},
		{"session-worktree-close-go", closing[0], main},
		{"session-worktree-close-rust", closing[1], main},
		{"session-worktree-commit-go", committing[0], main},
		{"session-worktree-commit-rust", committing[1], main},
		{"session-worktree-gone", filepath.Join(parent, "gone"), main},
	} {
		info := session.SessionInfo{ID: row.id, Directory: row.dir, FolderID: identity, Harness: "codex", Mode: "default", Transport: "acp", StartedBy: &owner, WorktreeOf: row.of, LastUsed: time.Unix(1700000000+int64(i), 0)}
		if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := store.DB.Exec("UPDATE sessions SET ended_at=5 WHERE id='session-worktree-dirty'"); err != nil {
		t.Fatal(err)
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	client := &http.Client{Timeout: 20 * time.Second}
	call := func(record network.NodeRecord, method, path, body string) (int, string) {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			t.Fatal(err)
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := client.Do(request)
		if err != nil {
			t.Fatalf("%s (Go %s, Rust %s): %v", path, goRecord.Address, rustRecord.Address, err)
		}
		defer response.Body.Close()
		data, _ := io.ReadAll(response.Body)
		return response.StatusCode, string(data)
	}
	compare := func(method, path, body string, status int) string {
		t.Helper()
		goStatus, goBody := call(goRecord, method, path, body)
		rustStatus, rustBody := call(rustRecord, method, path, body)
		if goStatus != status || goStatus != rustStatus || goBody != rustBody {
			at := 0
			for at < len(goBody) && at < len(rustBody) && goBody[at] == rustBody[at] {
				at++
			}
			from := max(0, at-200)
			t.Fatalf("%s %s %s: want %d, Go %d, Rust %d; differ at %d:\nGo   %.400q\nRust %.400q", method, path, body, status, goStatus, rustStatus, at, goBody[min(from, len(goBody)):], rustBody[min(from, len(rustBody)):])
		}
		return goBody
	}
	compare("PUT", "/api/worktrees/settings", "{\"folder\":\""+workspace+"\"}", 200)
	listed := compare("GET", "/api/worktrees", "", 200)
	for _, want := range []string{"\"orphaned\":true", "\"running\":1", "\"dirty\":1", "\"untracked\":1", "\"branch\":\"ap/busy\""} {
		if !strings.Contains(listed, want) {
			t.Fatalf("worktree list lacks %s: %s", want, listed)
		}
	}
	compare("GET", "/api/worktrees?directory="+main, "", 200)
	compare("GET", "/api/worktrees?directory=relative", "", 400)
	compare("GET", "/api/worktrees?directory="+root, "", 200)
	compare("POST", "/api/worktrees/remove", "{\"path\":\""+root+"\"}", 400)
	compare("POST", "/api/worktrees/remove", "{\"path\":\""+busy+"\"}", 409)
	compare("POST", "/api/worktrees/remove", "{\"path\":\""+dirty+"\"}", 409)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		if status, body := call(record, "POST", "/api/worktrees/remove", "{\"path\":\""+removable[i]+"\"}"); status != 200 || body != "{\"removed\":true}\n" {
			t.Fatalf("%s remove: %d %s", record.Address, status, body)
		}
		if _, err := os.Stat(removable[i]); !os.IsNotExist(err) {
			t.Fatalf("worktree %s still exists: %v", removable[i], err)
		}
	}
	compare("GET", "/api/worktrees", "", 200)

	// Pushing publishes the worktree's branch.
	compare("POST", "/api/worktrees/push", "{\"path\":\""+root+"\"}", 400)
	compare("POST", "/api/worktrees/push", "{\"path\":\""+detached+"\"}", 409)
	compare("POST", "/api/worktrees/push", "{\"path\":\""+orphan+"\"}", 400)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		if status, body := call(record, "POST", "/api/worktrees/push", "{\"path\":\""+pushing[i]+"\"}"); status != 200 || body != "{\"pushed\":true}\n" {
			t.Fatalf("%s push: %d %s", record.Address, status, body)
		}
		git(remote, "rev-parse", "--verify", "refs/heads/ap/"+filepath.Base(pushing[i]))
	}

	// Session Git: status, commit, pull request and merge.
	for _, id := range []string{"session-worktree-busy", "session-worktree-dirty", "session-worktree-main", "session-worktree-gone"} {
		compare("GET", "/api/sessions/"+id+"/git", "", 200)
		compare("GET", "/api/sessions/"+id+"/git?inspect=1", "", 200)
	}
	compare("GET", "/api/sessions/session-unknown/git", "", 404)
	compare("POST", "/api/sessions/session-worktree-main/git/commit", "{\"message\":\"x\"}", 409)
	compare("POST", "/api/sessions/session-worktree-busy/git/commit", "{\"message\":\"  \"}", 400)
	compare("POST", "/api/sessions/session-worktree-busy/git/commit", "{\"message\":\"nothing\"}", 409)
	compare("POST", "/api/sessions/session-worktree-main/git/merge", "", 409)
	// With gh installed the result depends on its sign-in, so only parity is checked.
	if goStatus, goBody := call(goRecord, "POST", "/api/sessions/session-worktree-busy/git/pr", ""); true {
		if rustStatus, rustBody := call(rustRecord, "POST", "/api/sessions/session-worktree-busy/git/pr", ""); rustStatus != goStatus || rustBody != goBody {
			t.Fatalf("pull request: Go %d %q, Rust %d %q", goStatus, goBody, rustStatus, rustBody)
		}
	}
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		id := []string{"session-worktree-commit-go", "session-worktree-commit-rust"}[i]
		if err := os.WriteFile(filepath.Join(committing[i], filepath.Base(committing[i])+".txt"), []byte("work\n"), 0600); err != nil {
			t.Fatal(err)
		}
		if status, body := call(record, "POST", "/api/sessions/"+id+"/git/commit", "{\"message\":\"Add work\"}"); status != 200 || !strings.HasPrefix(body, "{\"commit\":\"") {
			t.Fatalf("%s commit: %d %s", record.Address, status, body)
		}
		if status, body := call(record, "GET", "/api/sessions/"+id+"/git", ""); status != 200 || !strings.Contains(body, "\"ahead\":1") || !strings.Contains(body, "\"added\":1") {
			t.Fatalf("%s git after commit: %d %s", record.Address, status, body)
		}
		if status, body := call(record, "POST", "/api/sessions/"+id+"/git/merge", ""); status != 200 || body != "{\"merged\":true}\n" {
			t.Fatalf("%s merge: %d %s", record.Address, status, body)
		}
	}

	// Closing a chat removes its clean, merged worktree.
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		id := []string{"session-worktree-close-go", "session-worktree-close-rust"}[i]
		if status, body := call(record, "PATCH", "/api/sessions/"+id, "{\"closed\":true}"); status != 200 {
			t.Fatalf("%s close: %d %s", record.Address, status, body)
		}
		deadline := time.Now().Add(5 * time.Second)
		for {
			if _, err := os.Stat(closing[i]); os.IsNotExist(err) {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s kept the closed chat's worktree %s", record.Address, closing[i])
			}
			time.Sleep(50 * time.Millisecond)
		}
	}
}
