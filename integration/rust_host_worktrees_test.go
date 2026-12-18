package integration

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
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
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	// A fake gh: no pull request exists, and creating one prints its URL.
	bin := filepath.Join(root, "bin")
	if err := os.Mkdir(bin, 0700); err != nil {
		t.Fatal(err)
	}
	fake := "#!/bin/sh\ncase \"$2\" in create) echo https://github.com/fixture/repo/pull/7 ;; *) echo 'no pull requests found' >&2; exit 1 ;; esac\n"
	if err := os.WriteFile(filepath.Join(bin, "gh"), []byte(fake), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("GIT_OPTIONAL_LOCKS", "0")
	t.Setenv("GIT_AUTHOR_NAME", "Fixture")
	t.Setenv("GIT_AUTHOR_EMAIL", "fixture@example.com")
	t.Setenv("GIT_COMMITTER_NAME", "Fixture")
	t.Setenv("GIT_COMMITTER_EMAIL", "fixture@example.com")
	t.Setenv("GIT_AUTHOR_DATE", "2023-11-14T22:13:20Z")
	t.Setenv("GIT_COMMITTER_DATE", "2023-11-14T22:13:20Z")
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
	// Each gateway's own chat worktree is pushed, committed, merged and closed in turn.
	own := []string{worktree("go", false), worktree("rust", false)}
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
	if _, err := store.DB.Exec(`INSERT INTO node_settings(node_id,key,value) VALUES('fixture-worktree-node','sharing','{"enabled":false}'),('fixture-worktree-node','worktree_clean_after','never')`); err != nil {
		t.Fatal(err)
	}
	owner := session.Actor{Kind: "browser", User: "owner@example.com", Incarnation: "owner-fixture"}
	identity, err := network.FolderIdentity(main)
	if err != nil {
		t.Fatal(err)
	}
	for i, row := range []struct{ id, dir, of string }{
		{"session-worktree-main", main, ""},
		{"session-worktree-busy", busy, main},
		{"session-worktree-dirty", filepath.Join(dirty), main},
		{"session-worktree-go", own[0], main},
		{"session-worktree-rust", own[1], main},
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
	var mu sync.Mutex
	var exchanges []goParityHTTP
	recording := goParityFixtureDir(t) != ""
	normalize := strings.NewReplacer(parent, "$WORKTREES", root, "$ROOT")
	call := func(t *testing.T, record network.NodeRecord, method, path, body string) (int, string) {
		t.Helper()
		origin := "http://" + record.Address
		request, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(body))
		if err != nil {
			return 0, err.Error()
		}
		request.Header.Set("Origin", origin)
		request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
		response, err := client.Do(request)
		if err != nil {
			return 0, err.Error()
		}
		defer response.Body.Close()
		data, err := io.ReadAll(response.Body)
		if err != nil {
			return 0, err.Error()
		}
		if recording && record.Address == goRecord.Address {
			recordedBody := normalize.Replace(string(data))
			if method == "GET" && strings.HasPrefix(path, "/api/worktrees") && response.StatusCode == 200 {
				var list struct {
					Git       bool             `json:"git"`
					Worktrees []map[string]any `json:"worktrees"`
				}
				if err := json.Unmarshal([]byte(recordedBody), &list); err != nil {
					return 0, err.Error()
				}
				for _, tree := range list.Worktrees {
					if tree["orphaned"] == false {
						tree["size"] = tree["size"].(float64) - float64(len(root))
					}
					if len(tree["sessions"].([]any)) == 0 {
						delete(tree, "last_used")
					}
				}
				data, err := json.Marshal(list)
				if err != nil {
					return 0, err.Error()
				}
				recordedBody = string(data)
			}
			mu.Lock()
			exchanges = append(exchanges, goParityHTTP{Method: method, Path: normalize.Replace(path), Input: normalize.Replace(body), Status: response.StatusCode, Body: []string{recordedBody}})
			mu.Unlock()
		}
		return response.StatusCode, string(data)
	}
	compare := func(t *testing.T, method, path, body string, status int) string {
		t.Helper()
		type reply struct {
			status int
			body   string
		}
		fetch := func(record network.NodeRecord) reply {
			status, body := call(t, record, method, path, body)
			return reply{status, body}
		}
		var goReply, rustReply reply
		if method == "GET" || status >= 400 {
			goReply, rustReply = parityReplies(
				func() reply { return fetch(goRecord) },
				func() reply { return fetch(rustRecord) },
			)
		} else {
			// Both gateways use the same local remote; pushes must complete in order.
			goReply, rustReply = fetch(goRecord), fetch(rustRecord)
		}
		goStatus, goBody := goReply.status, goReply.body
		rustStatus, rustBody := rustReply.status, rustReply.body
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
	compare(t, "PUT", "/api/worktrees/settings", "{\"folder\":\""+workspace+"\"}", 200)
	t.Run("list", func(t *testing.T) {
		t.Run("all", func(t *testing.T) {
			t.Parallel()
			listed := compare(t, "GET", "/api/worktrees", "", 200)
			for _, want := range []string{"\"orphaned\":true", "\"running\":1", "\"dirty\":1", "\"untracked\":1", "\"branch\":\"ap/busy\""} {
				if !strings.Contains(listed, want) {
					t.Fatalf("worktree list lacks %s: %s", want, listed)
				}
			}
		})
		t.Run("project", func(t *testing.T) {
			t.Parallel()
			if scoped := compare(t, "GET", "/api/worktrees?directory="+main, "", 200); !strings.Contains(scoped, "\"branch\":\"ap/busy\"") || strings.Contains(scoped, "\"orphaned\":true") {
				t.Fatalf("scoped worktrees did not include the repository’s linked trees: %s", scoped)
			}

		})
		t.Run("empty", func(t *testing.T) {
			t.Parallel()
			compare(t, "GET", "/api/worktrees?directory="+root, "", 200)
		})
		compare(t, "GET", "/api/worktrees?directory=relative", "", 400)
	})

	compare(t, "POST", "/api/worktrees/remove", "{\"path\":\""+root+"\"}", 400)
	compare(t, "POST", "/api/worktrees/remove", "{\"path\":\""+busy+"\"}", 409)
	compare(t, "POST", "/api/worktrees/remove", "{\"path\":\""+dirty+"\"}", 409)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		home := []string{goHome, rustHome}[i]
		stopped := fixtureWorktreeApp(t, home, removable[i])
		if status, body := call(t, record, "POST", "/api/worktrees/remove", "{\"path\":\""+removable[i]+"\"}"); status != 200 || body != "{\"removed\":true}\n" {
			t.Fatalf("%s remove: %d %s", record.Address, status, body)
		}
		select {
		case request := <-stopped:
			if i == 0 {
				recordGoParity(t, "app-stop.json", []string{request})
			}
		default:
			t.Fatalf("%s removed a worktree without stopping its app", record.Address)
		}
		if _, err := os.Stat(removable[i]); !os.IsNotExist(err) {
			t.Fatalf("worktree %s still exists: %v", removable[i], err)
		}
	}

	// Pushing publishes the worktree's branch.
	compare(t, "POST", "/api/worktrees/push", "{\"path\":\""+root+"\"}", 400)
	compare(t, "POST", "/api/worktrees/push", "{\"path\":\""+detached+"\"}", 409)
	compare(t, "POST", "/api/worktrees/push", "{\"path\":\""+orphan+"\"}", 400)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		if status, body := call(t, record, "POST", "/api/worktrees/push", "{\"path\":\""+own[i]+"\"}"); status != 200 || body != "{\"pushed\":true}\n" {
			t.Fatalf("%s push: %d %s", record.Address, status, body)
		}
		git(remote, "rev-parse", "--verify", "refs/heads/ap/"+filepath.Base(own[i]))
	}

	// Session Git: status, commit, pull request and merge.
	t.Run("status", func(t *testing.T) {
		for _, name := range []string{"busy", "dirty", "main", "gone"} {
			t.Run(name, func(t *testing.T) {
				t.Parallel()
				path := "/api/sessions/session-worktree-" + name + "/git"
				compare(t, "GET", path, "", 200)
				compare(t, "GET", path+"?inspect=1", "", 200)
			})
		}
	})
	compare(t, "GET", "/api/sessions/session-unknown/git", "", 404)
	compare(t, "POST", "/api/sessions/session-worktree-main/git/commit", "{\"message\":\"x\"}", 409)
	compare(t, "POST", "/api/sessions/session-worktree-busy/git/commit", "{\"message\":\"  \"}", 400)
	compare(t, "POST", "/api/sessions/session-worktree-busy/git/commit", "{\"message\":\"nothing\"}", 409)
	compare(t, "POST", "/api/sessions/session-worktree-main/git/merge", "", 409)
	compare(t, "POST", "/api/sessions/session-worktree-busy/git/pr", "", 200)
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		id := []string{"session-worktree-go", "session-worktree-rust"}[i]
		if err := os.WriteFile(filepath.Join(own[i], filepath.Base(own[i])+".txt"), []byte("work\n"), 0600); err != nil {
			t.Fatal(err)
		}
		if status, body := call(t, record, "POST", "/api/sessions/"+id+"/git/commit", "{\"message\":\"Add work\"}"); status != 200 || !strings.HasPrefix(body, "{\"commit\":\"") {
			t.Fatalf("%s commit: %d %s", record.Address, status, body)
		}
		if status, body := call(t, record, "GET", "/api/sessions/"+id+"/git", ""); status != 200 || !strings.Contains(body, "\"ahead\":1") || !strings.Contains(body, "\"added\":1") {
			t.Fatalf("%s git after commit: %d %s", record.Address, status, body)
		}
		if status, body := call(t, record, "POST", "/api/sessions/"+id+"/git/merge", ""); status != 200 || body != "{\"merged\":true}\n" {
			t.Fatalf("%s merge: %d %s", record.Address, status, body)
		}
	}

	// Closing a chat removes its clean, merged worktree.
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		id := []string{"session-worktree-go", "session-worktree-rust"}[i]
		if status, body := call(t, record, "PATCH", "/api/sessions/"+id, "{\"closed\":true}"); status != 200 {
			t.Fatalf("%s close: %d %s", record.Address, status, body)
		}
		deadline := time.Now().Add(5 * time.Second)
		for {
			if _, err := os.Stat(own[i]); os.IsNotExist(err) {
				break
			}
			if time.Now().After(deadline) {
				t.Fatalf("%s kept the closed chat's worktree %s", record.Address, own[i])
			}
			time.Sleep(50 * time.Millisecond)
		}
	}
	for i := 0; i < len(exchanges); {
		end := i + 1
		if exchanges[i].Method == "GET" {
			for end < len(exchanges) && exchanges[end].Method == "GET" {
				end++
			}
			slices.SortFunc(exchanges[i:end], func(a, b goParityHTTP) int { return strings.Compare(a.Path, b.Path) })
		}
		i = end
	}
	recordGoParity(t, "worktrees.json", exchanges)
	recordGoParity(t, "gh.json", []string{fake})
}

func fixtureWorktreeApp(t *testing.T, home, path string) <-chan string {
	t.Helper()
	const node = "fixture-worktree-node"
	secret := strings.Repeat("a", 64)
	run := network.NewSessionID()
	stopped := make(chan string, 1)
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer "+secret {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		switch r.Method + " " + r.URL.Path {
		case "GET /state":
		case "POST /stop":
			if _, err := os.Stat(path); err != nil {
				t.Errorf("app stopped after worktree removal: %v", err)
			}
			select {
			case stopped <- r.Method + " " + r.URL.RequestURI():
			default:
				t.Error("app received a duplicate stop")
			}
		default:
			http.NotFound(w, r)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	}))
	t.Cleanup(worker.Close)
	dir := filepath.Join(home, "network", "apps", run)
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	record, err := json.Marshal(network.WorkerRecord{ID: run, Address: strings.TrimPrefix(worker.URL, "http://"), Secret: secret})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "worker.json"), record, 0600); err != nil {
		t.Fatal(err)
	}
	store := openCrewThreadStore(t, home)
	app := state.AppInstance{NodeID: node, Directory: path, Name: "fixture", RunID: run, State: "running"}
	if won, err := store.ClaimApp(t.Context(), app, "fixture", false); err != nil || !won {
		t.Fatalf("claim fixture app: %v, %v", won, err)
	}
	return stopped
}
