package integration

import (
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

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustGitHubStartGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" || runtime.GOOS == "windows" {
		t.Skip("requires pinned DB and Unix launch fixture")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	t.Setenv("AGENTPACK_TEST_ACP", "2")
	t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	fixture := filepath.Join(root, "events.jsonl")
	check(os.WriteFile(fixture, []byte("{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"fixture\"}}}\n"), 0600))
	t.Setenv("AGENTPACK_TEST_ACP_FIXTURE", fixture)
	repo := filepath.Join(root, "source")
	check(os.Mkdir(repo, 0700))
	git := func(directory string, args ...string) string {
		t.Helper()
		full := append([]string{"-C", directory, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"}, args...)
		out, err := exec.CommandContext(t.Context(), "git", full...).CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	git(repo, "init", "-q", "-b", "main")
	check(os.WriteFile(filepath.Join(repo, "README"), []byte("main"), 0600))
	check(os.Mkdir(filepath.Join(repo, "skill"), 0700))
	check(os.WriteFile(filepath.Join(repo, "skill", "SKILL.md"), []byte("---\nname: fixture-skill\ndescription: GitHub start test fixture\n---\n"), 0600))
	check(os.WriteFile(filepath.Join(repo, "agentpack.toml"), []byte("[package]\nname = \"fixture\"\nversion = \"0.0.1\"\n\n[dependencies]\n"), 0600))
	check(lockfile.PackLock{}.Save(repo))
	git(repo, "add", "README", "skill", "agentpack.toml", "pack.lock")
	git(repo, "commit", "-qm", "main")
	git(repo, "switch", "-qc", "feature")
	check(os.WriteFile(filepath.Join(repo, "README"), []byte("feature"), 0600))
	git(repo, "commit", "-qam", "feature")
	git(repo, "switch", "-q", "main")
	config := filepath.Join(root, "gitconfig")
	git(repo, "config", "--file", config, "url."+repo+".insteadOf", "https://github.com/fixture/start.git")
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	t.Setenv("AGENTPACK_HOME", goHome)
	binary := installBrowserParity(t, root, host, db)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm != "" {
		installProjectParityLibrary(t, root, "pm", pm)
	}
	seedLifecycleState(t, goHome, "github-start")
	seed := openCrewThreadStore(t, goHome)
	check(seed.Credentials().InsertGitIdentity(t.Context(), state.GitIdentity{
		ID: "github-fixture", Account: "owner@example.com", Name: "Fixture", Email: "fixture@example.invalid",
		Secret: native.GitIdentitySecret{GHToken: native.NewGitHubToken("fixture-clone-token")},
	}))
	check(seed.Close())
	goRecord, rustRecord := startCrewThreadParityBinary(t, goHome, rustHome, binary)
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	var packageHash string
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		home := []string{goHome, rustHome}[i]
		state := openCrewThreadStore(t, home)
		workspace := filepath.Join(home, "workspace")
		check(os.Mkdir(workspace, 0700))
		call := func(method, path string, payload any, want int) []byte {
			t.Helper()
			body, err := json.Marshal(payload)
			check(err)
			origin := "http://" + record.Address
			req, err := http.NewRequestWithContext(t.Context(), method, origin+path, strings.NewReader(string(body)))
			check(err)
			req.Header.Set("Origin", origin)
			req.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			res, err := client.Do(req)
			check(err)
			defer res.Body.Close()
			data, err := io.ReadAll(res.Body)
			check(err)
			if res.StatusCode != want {
				t.Fatalf("%s %s: %d %s, want %d", home, path, res.StatusCode, data, want)
			}
			return data
		}
		call("PUT", "/api/worktrees/settings", map[string]string{"folder": workspace, "clean_after": "never"}, 200)
		badClone := map[string]any{
			"id": "session-6123456789abcdef0123456789abcdef", "transport": "terminal", "harness": "codex", "mode": "default",
			"github": map[string]string{"account": "github-fixture", "owner": "fixture", "name": "start", "branch": "no-such-branch"},
		}
		for range 2 {
			body := call("POST", "/api/sessions", badClone, 422)
			var problem struct{ Field string }
			check(json.Unmarshal(body, &problem))
			if problem.Field != "github" || strings.Contains(string(body), "fixture-clone-token") {
				t.Fatalf("incorrect GitHub failure: %s", body)
			}
		}
		ids := []string{"session-4123456789abcdef0123456789abcdef", "session-5123456789abcdef0123456789abcdef"}
		var main string
		for index, branch := range []string{"main", "feature"} {
			id := ids[index]
			input := map[string]any{"id": id, "transport": "acp", "harness": "codex", "mode": "default", "github": map[string]string{"account": "github-fixture", "owner": "fixture", "name": "start", "branch": branch}}
			if index == 0 && pm != "" {
				input["packages"] = []string{"./skill"}
			}
			stopAtCleanup(t, []string{home}, id)
			result := call("POST", "/api/sessions", input, 200)
			var pending session.SessionInfo
			check(json.Unmarshal(result, &pending))
			if pending.ID != id || pending.Directory != "" {
				t.Fatalf("unexpected start claim: %s", result)
			}
			awaitStart(t, state.Reader, id, 0)
			row, err := session.StoredSession(t.Context(), state.Reader, id)
			check(err)
			data, err := os.ReadFile(filepath.Join(row.Directory, "README"))
			check(err)
			if string(data) != branch {
				t.Fatalf("%s selected %q instead of branch %q", home, data, branch)
			}
			if index == 0 {
				main = row.Directory
				if pm != "" {
					lock, err := lockfile.LoadFromPath(filepath.Join(main, "pack.lock"))
					check(err)
					if len(lock.Packages) != 1 || lock.Packages[0].Module != "skill" || lock.Packages[0].Kind != "skill" || !lock.Packages[0].Direct || lock.Packages[0].ContentHash == "" {
						t.Fatalf("clone did not install its requested skill before starting: %+v", lock.Packages)
					}
					if i == 0 {
						packageHash = lock.Packages[0].ContentHash
					} else if lock.Packages[0].ContentHash != packageHash {
						t.Fatalf("package hash differs from Go: got %s, want %s", lock.Packages[0].ContentHash, packageHash)
					}
				}
				if row.WorktreeOf != "" || !strings.HasPrefix(main, filepath.Join(workspace, "projects")+string(os.PathSeparator)) {
					t.Fatalf("clone is outside workspace: %+v", row)
				}
			} else if row.WorktreeOf != main || row.Directory == main || git(main, "branch", "--show-current") != "main" {
				t.Fatalf("selected branch altered or duplicated the main checkout: %+v", row)
			}
		}
	}
}
