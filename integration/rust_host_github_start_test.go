package integration

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/staging"
	"github.com/olegpustovit/agentpack/internal/state"
)

func githubStartProjectContents(ctx context.Context, directory string) (network.ProjectContents, error) {
	contents, err := projectParityContents(ctx, directory)
	if err != nil || len(contents.Packages) == 0 {
		return contents, err
	}
	lock, err := lockfile.LoadFromPath(paths.LockPath(directory))
	if err != nil {
		return contents, err
	}
	project, err := manifest.Load(directory)
	if err != nil {
		return contents, err
	}
	entries, err := staging.CollectMCP(directory, lock, project, nil)
	if err != nil {
		return contents, err
	}
	logins, err := mcp.ReadProjectLogins(directory)
	if err != nil {
		return contents, err
	}
	for name, entry := range entries {
		_, chosen := logins.ForServer(name, entry)
		contents.MCP = append(contents.MCP, network.ProjectMCP{
			Name: name, Source: string(entry.Source), Module: entry.Module,
			URL: mcp.LoginURL(entry.Server), ProjectLogin: chosen,
		})
	}
	return contents, nil
}

func saveGitHubStartPluginLogins(_ context.Context, input gateway.ProjectSettingsInput) error {
	path, err := paths.ProjectMCPPluginLoginsPath(input.Directory)
	if err != nil {
		return err
	}
	return mcp.SaveProjectPluginLogins(path, input.PluginLogins)
}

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
	const events = "{\"seq\":1,\"ts\":1000,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"fixture\"}}}\n"
	fixture := filepath.Join(root, "events.jsonl")
	check(os.WriteFile(fixture, []byte(events), 0600))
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
	plugin := filepath.Join(repo, "plugin")
	check(os.MkdirAll(filepath.Join(plugin, ".claude-plugin"), 0700))
	check(os.WriteFile(filepath.Join(plugin, ".claude-plugin", "plugin.json"), []byte(`{"name":"fixture-plugin"}`), 0600))
	check(os.WriteFile(filepath.Join(plugin, ".mcp.json"), []byte(`{
		"docs":{"type":"http","url":"https://fixture.invalid/mcp/"},
		"private":{"type":"http","url":"https://fixture.invalid/mcp","headers":{"authorization":"fixture"}},
		"approved":{"type":"http","url":"https://fixture.invalid/approved"}
	}`), 0600))
	check(lockfile.PackLock{}.Save(repo))
	git(repo, "add", "README", "skill", "plugin", "agentpack.toml", "pack.lock")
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
	for index, login := range []struct{ id, url, kind, account string }{
		{"other-account", "https://fixture.invalid/mcp", mcp.CredentialHeader, "member@example.com"},
		{"env", "https://fixture.invalid/mcp", mcp.CredentialEnv, "owner@example.com"},
		{"first", "https://fixture.invalid/mcp", mcp.CredentialHeader, "owner@example.com"},
		{"later", "https://fixture.invalid/mcp", mcp.CredentialHeader, "owner@example.com"},
		{"approved", "https://fixture.invalid/approved", mcp.CredentialHeader, "owner@example.com"},
	} {
		_, err := seed.DB.Exec(`INSERT INTO mcp_credentials(id,match,kind,account,state,created_node,created_at)
			VALUES(?,?,?,?,'{"status":"connected"}','github-start',?)`, login.id, login.url, login.kind, login.account, index+1)
		check(err)
	}
	_, err = seed.DB.Exec("INSERT INTO mcp_credential_approvals(credential_id,module) VALUES('approved','plugin')")
	check(err)
	recording := goParityFixtureDir(t) != ""
	observations := make(map[string][]goParityHTTP)
	proofs := make(map[string]any)
	source, clone := make(map[string][]byte), make(map[string][]byte)
	var input []string
	capture := func(dir string, dest map[string][]byte) {
		t.Helper()
		check(filepath.WalkDir(dir, func(path string, entry os.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if entry.IsDir() {
				if entry.Name() == "hooks" || entry.Name() == "logs" {
					return filepath.SkipDir
				}
				return nil
			}
			if !entry.Type().IsRegular() {
				return fmt.Errorf("unexpected nonregular Git fixture file: %s", path)
			}
			name, err := filepath.Rel(dir, path)
			if err != nil {
				return err
			}
			data, err := os.ReadFile(path)
			dest[name] = bytes.ReplaceAll(data, []byte(root), []byte("$ROOT"))
			return err
		}))
	}
	if recording {
		if pm == "" {
			t.Fatal("record this scenario with AGENTPACK_RUST_PM to include installed packages and plugin logins")
		}
		capture(repo, source)
		input = append(input, goParitySeedRows(t, seed.DB, "git_identities", "id,account,label,name,email,created_node,created_at,secret")...)
		input = append(input, goParitySeedRows(t, seed.DB, "mcp_credentials", "id,match,kind,account,state,created_node,created_at")...)
		input = append(input, goParitySeedRows(t, seed.DB, "mcp_credential_approvals", "credential_id,module,created_at")...)
		t.Cleanup(func() {
			if !t.Failed() {
				recordGoParity(t, "github-start.json", map[string]any{"source": source, "clone": clone, "sql": input, "events": events, "http": observations, "proofs": proofs})
			}
		})
	}
	check(seed.Close())
	goRecord, rustRecord := startCrewThreadParityBinary(t, goHome, rustHome, binary)
	client := &http.Client{Timeout: 5 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	var packageHash string
	for i, record := range []network.NodeRecord{goRecord, rustRecord} {
		home := []string{goHome, rustHome}[i]
		group := "reject"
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
			if recording && i == 0 {
				clean := strings.NewReplacer(goHome, "$HOME", root, "$ROOT")
				expected := string(data)
				if path == "/api/sessions" && want == 200 {
					var pending session.SessionInfo
					check(json.Unmarshal(data, &pending))
					value, err := json.Marshal(map[string]string{"id": pending.ID, "directory": pending.Directory, "conversation_state": pending.ConversationState})
					check(err)
					expected = string(value)
				}
				observations[group] = append(observations[group], goParityHTTP{Method: method, Path: path, Input: clean.Replace(string(body)), Status: res.StatusCode,
					Request: map[string]string{"Origin": "$ORIGIN", "Cookie": "agentpack_session=owner"}, Headers: []string{res.Header.Get("Content-Type")}, Body: []string{clean.Replace(expected)}})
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
			group = branch
			id := ids[index]
			input := map[string]any{"id": id, "transport": "acp", "harness": "codex", "mode": "default", "github": map[string]string{"account": "github-fixture", "owner": "fixture", "name": "start", "branch": branch}}
			if index == 0 && pm != "" {
				input["packages"] = []string{"./skill", "./plugin"}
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
					if len(lock.Packages) != 2 {
						t.Fatalf("clone did not install both requested packages: %+v", lock.Packages)
					}
					for _, pkg := range lock.Packages {
						if pkg.ContentHash == "" || !pkg.Direct || (pkg.Module != "skill" && pkg.Module != "plugin") || string(pkg.Kind) != pkg.Module {
							t.Fatalf("unexpected package in clone: %+v", pkg)
						}
						if pkg.Module == "skill" {
							if i == 0 {
								packageHash = pkg.ContentHash
							} else if pkg.ContentHash != packageHash {
								t.Fatalf("package hash differs from Go: got %s, want %s", pkg.ContentHash, packageHash)
							}
						}
					}
					key, err := paths.ProjectPathHash(main)
					check(err)
					raw, err := os.ReadFile(filepath.Join(home, "projects", key, "mcp-plugin-logins.json"))
					check(err)
					var logins map[string]mcp.PluginLogin
					check(json.Unmarshal(raw, &logins))
					want := map[string]mcp.PluginLogin{"docs": {Module: "plugin", URL: "https://fixture.invalid/mcp", Credential: "first"}}
					if !maps.Equal(logins, want) {
						t.Fatalf("%s selected plugin logins %+v, want %+v", home, logins, want)
					}
					if recording && i == 0 {
						proofs["logins"] = logins
						var entries []map[string]any
						for _, pkg := range lock.Packages {
							entries = append(entries, map[string]any{"kind": pkg.Kind, "module": pkg.Module, "direct": pkg.Direct, "content_hash": pkg.ContentHash})
						}
						proofs["packages"] = entries
						capture(main, clone)
					}
				}
				if row.WorktreeOf != "" || !strings.HasPrefix(main, filepath.Join(workspace, "projects")+string(os.PathSeparator)) {
					t.Fatalf("clone is outside workspace: %+v", row)
				}
			} else if row.WorktreeOf != main || row.Directory == main || git(main, "branch", "--show-current") != "main" {
				t.Fatalf("selected branch altered or duplicated the main checkout: %+v", row)
			}
			if recording && i == 0 {
				key := sha256.Sum256([]byte(main))
				clean := strings.NewReplacer(main, "$MAIN", goHome, "$HOME", root, "$ROOT", fmt.Sprintf("%x", key[:8]), "$KEY")
				proofs[branch] = map[string]string{"directory": clean.Replace(row.Directory), "worktree_of": clean.Replace(row.WorktreeOf), "main": strings.ReplaceAll(main, goHome, "$HOME"), "readme": string(data)}
			}
		}
	}
}
