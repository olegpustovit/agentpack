package integration

import (
	"context"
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

	"github.com/olegpustovit/agentpack/internal/gateway"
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
	binary := installBrowserParity(t, root, host, db)
	client := &http.Client{Timeout: 10 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	for _, lane := range []string{"Go", "Rust"} {
		t.Run(lane, func(t *testing.T) {
			check := func(err error) {
				t.Helper()
				if err != nil {
					t.Fatal(err)
				}
			}
			git := func(dir string, args ...string) string {
				t.Helper()
				full := append([]string{"-C", dir, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"}, args...)
				output, err := exec.CommandContext(t.Context(), "git", full...).CombinedOutput()
				if err != nil {
					t.Fatalf("git %v: %v %s", args, err, output)
				}
				return strings.TrimSpace(string(output))
			}
			home := filepath.Join(root, lane)
			workspace := filepath.Join(home, "workspace")
			main := filepath.Join(workspace, "repo")
			const node = "cleanup-node"
			seedLifecycleState(t, home, node)
			store := openCrewThreadStore(t, home)
			_, err := store.DB.Exec("INSERT INTO node_settings(node_id,key,value) VALUES(?,'workspace_folder',?)", node, workspace)
			check(err)
			check(store.Close())
			check(os.MkdirAll(main, 0700))
			git(main, "init", "-q", "-b", "main")
			check(os.WriteFile(filepath.Join(main, "tracked"), []byte("base"), 0600))
			git(main, "add", "tracked")
			git(main, "commit", "-qm", "base")
			sum := sha256.Sum256([]byte(git(main, "rev-parse", "--show-toplevel")))
			parent := filepath.Join(workspace, "worktrees", hex.EncodeToString(sum[:8]))
			trees := func(prefix string) (dirty, clean string) {
				t.Helper()
				dirty, clean = filepath.Join(parent, prefix+"-dirty"), filepath.Join(parent, prefix+"-clean")
				git(main, "worktree", "add", "-qb", "ap/"+filepath.Base(dirty), dirty)
				git(main, "worktree", "add", "-qb", "ap/"+filepath.Base(clean), clean)
				for name, content := range map[string]string{"tracked": "edited", "untracked": "saved"} {
					check(os.WriteFile(filepath.Join(dirty, name), []byte(content), 0600))
				}
				return dirty, clean
			}
			verify := func(dirty, clean string) {
				t.Helper()
				for _, dir := range []string{dirty, clean} {
					if _, err := os.Stat(dir); !os.IsNotExist(err) {
						t.Fatalf("%s still present: %v", dir, err)
					}
				}
				ref := "refs/agentpack/park/" + filepath.Base(dirty)
				if got := git(main, "show", ref+":tracked"); got != "edited" {
					t.Fatalf("tracked snapshot = %q", got)
				}
				if got := git(main, "show", ref+":untracked"); got != "saved" {
					t.Fatalf("untracked snapshot = %q", got)
				}
				git(main, "rev-parse", "--verify", "refs/heads/ap/"+filepath.Base(dirty))
			}
			dirty, clean := trees("startup")
			old := time.Now().Add(-8 * 24 * time.Hour)
			check(os.Chtimes(dirty, old, old))
			check(os.Chtimes(clean, old, old))
			var record network.NodeRecord
			if lane == "Rust" {
				record, _, _ = startManagedRust(t, binary, home)
			} else {
				ctx, cancel := context.WithCancel(t.Context())
				done := make(chan error, 1)
				go func() { done <- runLifecycleGoFixture(ctx, home) }()
				t.Cleanup(func() {
					cancel()
					if err := <-done; err != nil {
						t.Error(err)
					}
				})
				check(gateway.WaitForGateway(ctx, home))
				record, err = network.LoadNode(home)
				check(err)
			}
			deadline := time.Now().Add(5 * time.Second)
			for {
				_, dirtyErr := os.Stat(dirty)
				_, cleanErr := os.Stat(clean)
				if os.IsNotExist(dirtyErr) && os.IsNotExist(cleanErr) {
					break
				}
				if time.Now().After(deadline) {
					t.Fatal("startup worktree cleanup did not finish")
				}
				time.Sleep(20 * time.Millisecond)
			}
			verify(dirty, clean)
			origin := "http://" + record.Address
			call := func(method, path, body string) *http.Response {
				t.Helper()
				request, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
				check(err)
				request.Header.Set("Origin", origin)
				request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
				response, err := client.Do(request)
				check(err)
				if response.StatusCode != 200 {
					response.Body.Close()
					t.Fatalf("%s %s: %s", method, path, response.Status)
				}
				return response
			}
			call("PUT", "/api/worktrees/settings", "{\"clean_after\":\"never\"}").Body.Close()
			dirty, clean = trees("manual")
			response := call("POST", "/api/worktrees/clean", "")
			defer response.Body.Close()
			var result struct {
				Parked, Removed int
				Freed           int64
			}
			check(json.NewDecoder(response.Body).Decode(&result))
			if result.Parked != 1 || result.Removed != 1 || result.Freed < 11 {
				t.Fatalf("clean returned %+v", result)
			}
			verify(dirty, clean)
		})
	}
}
