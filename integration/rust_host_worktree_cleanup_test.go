package integration

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
)

func TestRustWorktreeCleanupGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" || runtime.GOOS == "windows" {
		t.Skip("requires pinned DB and Unix worktrees")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	seedLifecycleState(t, goHome, "cleanup-node")
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, db)
	client := &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	git := func(dir string, args ...string) string {
		t.Helper()
		full := append([]string{"-C", dir, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"}, args...)
		output, err := exec.CommandContext(t.Context(), "git", full...).CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v %s", args, err, output)
		}
		return strings.TrimSpace(string(output))
	}
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		workspace := filepath.Join(root, []string{"go-ws", "rs-ws"}[i])
		main := filepath.Join(workspace, "repo")
		if err := os.MkdirAll(main, 0700); err != nil {
			t.Fatal(err)
		}
		git(main, "init", "-q", "-b", "main")
		if err := os.WriteFile(filepath.Join(main, "tracked"), []byte("base"), 0600); err != nil {
			t.Fatal(err)
		}
		git(main, "add", "tracked")
		git(main, "commit", "-qm", "base")
		sum := sha256.Sum256([]byte(git(main, "rev-parse", "--show-toplevel")))
		parent := filepath.Join(workspace, "worktrees", hex.EncodeToString(sum[:8]))
		dirty, clean := filepath.Join(parent, "dirty"), filepath.Join(parent, "clean")
		git(main, "worktree", "add", "-qb", "ap/dirty", dirty)
		git(main, "worktree", "add", "-qb", "ap/clean", clean)
		for path, content := range map[string]string{"tracked": "edited", "untracked": "saved"} {
			if err := os.WriteFile(filepath.Join(dirty, path), []byte(content), 0600); err != nil {
				t.Fatal(err)
			}
		}
		origin := "http://" + record.Address
		call := func(method, path, body string) *http.Response {
			t.Helper()
			request, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
			if err != nil {
				t.Fatal(err)
			}
			request.Header.Set("Origin", origin)
			request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			response, err := client.Do(request)
			if err != nil {
				t.Fatal(err)
			}
			if response.StatusCode != 200 {
				response.Body.Close()
				t.Fatalf("%s %s: %s", method, path, response.Status)
			}
			return response
		}
		body, err := json.Marshal(map[string]string{"folder": workspace, "clean_after": "never"})
		if err != nil {
			t.Fatal(err)
		}
		call("PUT", "/api/worktrees/settings", string(body)).Body.Close()
		response := call("POST", "/api/worktrees/clean", "")
		var result struct {
			Parked, Removed int
			Freed           int64
		}
		if err := json.NewDecoder(response.Body).Decode(&result); err != nil {
			response.Body.Close()
			t.Fatal(err)
		}
		response.Body.Close()
		if result.Parked != 1 || result.Removed != 1 || result.Freed < 11 {
			t.Fatalf("%s clean returned %+v", record.Address, result)
		}
		for _, dir := range []string{dirty, clean} {
			if _, err := os.Stat(dir); !os.IsNotExist(err) {
				t.Fatalf("%s still present: %v", dir, err)
			}
		}
		if got := git(main, "show", "refs/agentpack/park/dirty:tracked"); got != "edited" {
			t.Fatalf("tracked snapshot = %q", got)
		}
		if got := git(main, "show", "refs/agentpack/park/dirty:untracked"); got != "saved" {
			t.Fatalf("untracked snapshot = %q", got)
		}
		git(main, "rev-parse", "--verify", "refs/heads/ap/dirty")
	}
}
