package integration

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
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
	type parked struct {
		Tracked, Untracked string
		DirtyBranch        bool
		Removed            [2]bool
	}
	const base, edited, saved = "base", "edited", "saved"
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
			check(os.WriteFile(filepath.Join(main, "tracked"), []byte(base), 0600))
			git(main, "add", "tracked")
			git(main, "commit", "-qm", "base")
			sum := sha256.Sum256([]byte(git(main, "rev-parse", "--show-toplevel")))
			parent := filepath.Join(workspace, "worktrees", hex.EncodeToString(sum[:8]))
			recording := lane == "Go" && goParityFixtureDir(t) != ""
			capture := func() map[string][]byte {
				t.Helper()
				files := make(map[string][]byte)
				check(filepath.WalkDir(workspace, func(path string, entry os.DirEntry, err error) error {
					if err != nil {
						return err
					}
					if entry.IsDir() {
						if entry.Name() == "logs" || entry.Name() == "hooks" {
							return filepath.SkipDir
						}
						return nil
					}
					relative, err := filepath.Rel(workspace, path)
					if err != nil {
						return err
					}
					data, err := os.ReadFile(path)
					if err != nil {
						return err
					}
					key := strings.ReplaceAll(relative, filepath.Base(parent), "$PROJECT")
					data = bytes.ReplaceAll(data, []byte(parent), []byte("$WORKSPACE/worktrees/$PROJECT"))
					files[key] = bytes.ReplaceAll(data, []byte(workspace), []byte("$WORKSPACE"))
					return nil
				}))
				return files
			}
			trees := func(prefix string) (dirty, clean string) {
				t.Helper()
				dirty, clean = filepath.Join(parent, prefix+"-dirty"), filepath.Join(parent, prefix+"-clean")
				git(main, "worktree", "add", "-qb", "ap/"+filepath.Base(dirty), dirty)
				git(main, "worktree", "add", "-qb", "ap/"+filepath.Base(clean), clean)
				for name, content := range map[string]string{"tracked": edited, "untracked": saved} {
					check(os.WriteFile(filepath.Join(dirty, name), []byte(content), 0600))
				}
				return dirty, clean
			}
			verify := func(dirty, clean string) parked {
				t.Helper()
				var state parked
				for i, dir := range []string{dirty, clean} {
					if _, err := os.Stat(dir); !os.IsNotExist(err) {
						t.Fatalf("%s still present: %v", dir, err)
					}
					state.Removed[i] = true
				}
				ref := "refs/agentpack/park/" + filepath.Base(dirty)
				state.Tracked = git(main, "show", ref+":tracked")
				state.Untracked = git(main, "show", ref+":untracked")
				if state.Tracked != edited || state.Untracked != saved {
					t.Fatalf("parked snapshot = %+v", state)
				}
				state.DirtyBranch = git(main, "rev-parse", "--verify", "refs/heads/ap/"+filepath.Base(dirty)) != ""
				return state
			}
			dirty, clean := trees("startup")
			var startupFiles, manualFiles map[string][]byte
			if recording {
				startupFiles = capture()
			}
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
			startup := verify(dirty, clean)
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
			const setting = "{\"clean_after\":\"never\"}"
			settings := call("PUT", "/api/worktrees/settings", setting)
			settingsBody, err := io.ReadAll(settings.Body)
			settings.Body.Close()
			check(err)
			dirty, clean = trees("manual")
			if recording {
				manualFiles = capture()
			}
			var markers int64
			for _, tree := range []string{dirty, clean} {
				info, err := os.Stat(filepath.Join(tree, ".git"))
				check(err)
				markers += info.Size()
			}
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
			manual := verify(dirty, clean)
			if recording {
				recordGoParity(t, "cleanup.json", map[string]any{
					"startup_files": startupFiles, "manual_files": manualFiles, "startup": startup, "manual": manual,
					"settings": goParityHTTP{Method: "PUT", Path: "/api/worktrees/settings", Input: setting, Status: settings.StatusCode,
						Headers: []string{settings.Header.Get("Content-Type")}, Body: []string{strings.ReplaceAll(string(settingsBody), home, "$HOME")}},
					"clean": goParityHTTP{Method: "POST", Path: "/api/worktrees/clean", Status: response.StatusCode,
						Headers: []string{response.Header.Get("Content-Type")}},
					"parked": result.Parked, "removed": result.Removed, "file_bytes": [2]int64{int64(len(edited) + len(saved)), result.Freed - markers - int64(len(edited)+len(saved))},
				})
			}
		})
	}
}
