//go:build linux || darwin

package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func testRustCodexLaunchGoParity(t *testing.T, mode string, withMCP bool) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, library := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CODEX")
	if pm == "" || library == "" {
		t.Skip("set AGENTPACK_RUST_PM and AGENTPACK_RUST_CODEX to the candidate libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_codex", library)
	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string, permissions os.FileMode) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), permissions); err != nil {
			t.Fatal(err)
		}
	}
	cleanHomes := func() {
		t.Helper()
		dir, err := codex.ProjectHomes(project)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.RemoveAll(dir) })
	}
	cleanHomes()
	t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "")
	t.Setenv("AGENTPACK_SESSION_WORKER", "")
	fake := filepath.Join(t.TempDir(), "codex")
	const fakeScript = "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$CODEX_HOME\" \"$@\"\n"
	write(fake, fakeScript, 0700)
	t.Setenv("CODEX_PATH", fake)
	native := filepath.Join(os.Getenv("HOME"), ".codex")
	config := "commit_attribution = 'fixture'\nmodel = 'fixture'\n"
	if withMCP {
		config += "\n[mcp_servers.shadowed]\ncommand = 'native-tool'\n"
	}
	write(filepath.Join(native, "config.toml"), config, 0644)
	write(filepath.Join(native, "auth.json"), `{"OPENAI_API_KEY":"fixture"}`, 0600)
	const nativeHooks = `{"SessionStart":[{"matcher":"startup","type":"command","command":"true","timeout":2,"async":true}],"PreToolUse":[{"matcher":"Read","hooks":[{"type":"command","command":"echo user-hook"}]}],"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"true"},{"type":"prompt","prompt":"Synthetic fixture"}]}]}`
	write(filepath.Join(native, "hooks.json"), nativeHooks, 0600)
	history := filepath.Join(native, "history.jsonl")
	write(history, "fixture", 0600)
	if err := os.Truncate(history, 32<<20); err != nil {
		t.Fatal(err)
	}
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	writeLaunchMode(t, project, mode)
	write(filepath.Join(project, ".agents", "codex", "hooks.json"), `{"hooks":{"PreToolUse":[{"matcher":"Read","hooks":[{"type":"command","command":"echo workspace-hook"}]}]}}`, 0644)
	authoredGuide := filepath.Join(project, ".agents", "AGENTS.md")
	write(authoredGuide, "# Fixture instructions\n", 0644)
	write(filepath.Join(project, ".agents", "commands", "project-check.md"), "---\nname: Project check\ndescription: Check project files\n---\nCheck project files.\n", 0644)
	write(filepath.Join(project, ".agents", "agents", "project-review.md"), "---\nname: Project review\ndescription: Review project files\n---\nReview project files.\n", 0644)
	if withMCP {
		path := paths.ManifestPath(project)
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		const mcp = "\n[mcp.servers.fixture]\ncommand = 'tool'\nargs = ['<value>']\nenv = { EXAMPLE = '<fixture>' }\ncwd = '/fixture'\n" +
			"[mcp.servers.disabled]\ncommand = 'disabled-tool'\n[mcp.servers.shadowed]\ncommand = 'ignored'\n" +
			"[mcp.servers.remote]\nurl = 'http://127.0.0.1:1/sse'\ntype = 'sse'\nheaders = { 'X-Fixture' = '<fixture>' }\n" +
			"[mcp.servers.oauth]\nurl = 'http://127.0.0.1:1/mcp'\noauth = { client_id = 'fixture-client', client_secret = 'fixture-private', scopes = ['read', 'write'], callback_port = 1222 }\n" +
			"[mcp.servers.offline]\nurl = 'http://127.0.0.1:1/disabled'\ndisabled = true\n[mcp.enabled]\ndisabled = false\n"
		write(path, string(data)+mcp, 0644)
	}
	lock := lockfile.EmptyForProject(project)
	source := t.TempDir()
	write(filepath.Join(source, "SKILL.md"), "---\nname: Fixture\ndescription: Tests the launch\n---\nBody\n", 0644)
	key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:codex-launch")
	if err != nil {
		t.Fatal(err)
	}
	lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
	plugin := t.TempDir()
	write(filepath.Join(plugin, ".claude-plugin", "plugin.json"), `{"name":"artifact-collisions"}`, 0644)
	write(filepath.Join(plugin, "agents", "ops", "reviewer.md"), "---\ndescription: Ops review\n---\nReview operations.\n", 0644)
	write(filepath.Join(plugin, "agents", "team", "reviewer.md"), "---\ndescription: Team review\n---\nReview changes.\n", 0644)
	write(filepath.Join(plugin, ".cursor", "rules", "reviewer.mdc"), "---\ndescription: Review rule\nlicense: MIT\n---\nApply the review rule.\n", 0644)
	write(filepath.Join(plugin, "commands", "reviewer.md"), "---\ndescription: Review command\n---\nRun the review.\n", 0644)
	pluginKey, pluginCommit, _, pluginContent, err := cache.CopyPackageDirToCache(plugin, "fixture:codex-launch-artifacts")
	if err != nil {
		t.Fatal(err)
	}
	lock.Packages = append(lock.Packages, lockfile.Package{
		Module: "local/artifact-collisions", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "artifact-collisions",
		URL: cache.FileURL(plugin), Commit: pluginCommit, CacheKey: pluginKey, ContentHash: pluginContent,
	})
	lockData, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	write(paths.LockPath(project), string(lockData), 0644)
	args := []string{"--debug", "codex", "--workspace", project, "--mode", mode, "--yolo", "exec", "--", "--mode=child"}
	recording := goParityFixtureDir(t) != ""
	if recording {
		recordFrozenInputs(t, project, os.Getenv("AGENTPACK_HOME"), map[string]string{key: source, pluginKey: plugin}, nil)
		recordGoParity(t, "native.json", []stagingReplayFile{
			{Path: "HOME/.codex/config.toml", Body: config, Mode: 0644},
			{Path: "HOME/.codex/auth.json", Body: `{"OPENAI_API_KEY":"fixture"}`, Mode: 0600},
			{Path: "HOME/.codex/hooks.json", Body: nativeHooks, Mode: 0600},
		})
	}
	var goOut, goErr bytes.Buffer
	runner := cli.NewRunner()
	runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), &goOut, &goErr
	if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
		t.Fatalf("Go launch status %d, %v: %s", code, err, goErr.Bytes())
	}
	goStage, err := paths.StagingRootForMode(project, mode)
	if err != nil {
		t.Fatal(err)
	}
	projectStage, _, err := paths.StagingProjectDir(project)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = paths.ReleaseStagingSelections(projectStage) })
	wantArgs := bytes.Split(goOut.Bytes(), []byte{0})
	goHome, releaseHome, err := codex.LeaseHome(project, mode)
	if err != nil || goHome != string(wantArgs[1]) {
		t.Fatalf("lease Go Codex home %q: %v", goHome, err)
	}
	t.Cleanup(func() { _ = releaseHome() })
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	cleanHomes()
	run := func(warm bool) string {
		t.Helper()
		var diagnostics bytes.Buffer
		command := exec.CommandContext(t.Context(), binary, args...)
		command.Stderr = &diagnostics
		out, err := command.Output()
		if err != nil {
			t.Fatalf("Rust Codex launch: %v: %s", err, diagnostics.Bytes())
		}
		if !strings.Contains(diagnostics.String(), fmt.Sprintf("fast-sync=%t", warm)) {
			t.Fatalf("launch diagnostics: %s", diagnostics.Bytes())
		}
		gotArgs := bytes.Split(out, []byte{0})
		if len(gotArgs) != len(wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		home := string(gotArgs[1])
		gotArgs[1] = wantArgs[1]
		if !reflect.DeepEqual(gotArgs, wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		return home
	}
	wantAgent, err := os.ReadFile(filepath.Join(goHome, "agents", "reviewer.toml"))
	if err != nil || !bytes.Contains(wantAgent, []byte("Review changes.")) {
		t.Fatalf("Go Codex agent must use the final source: %q (%v)", wantAgent, err)
	}
	for skill, body := range map[string]string{
		"reviewer": "Apply the review rule.", "reviewer-agent": "Review operations.",
		"reviewer-agent-2": "Review changes.", "reviewer-command": "Run the review.",
	} {
		contents, err := os.ReadFile(filepath.Join(goHome, "skills", skill, "SKILL.md"))
		if err != nil || !bytes.Contains(contents, []byte(body)) {
			t.Fatalf("Go Codex skill %s: %q (%v)", skill, contents, err)
		}
	}
	rustHome := run(false)
	gotHooks, err := os.ReadFile(filepath.Join(rustHome, "hooks.json"))
	if err != nil || !bytes.Contains(gotHooks, []byte("echo workspace-hook")) || !bytes.Contains(gotHooks, []byte("echo user-hook")) {
		t.Fatalf("Codex launch omitted a native hook: %s (%v)", gotHooks, err)
	}
	authored, err := os.Stat(authoredGuide)
	if err != nil {
		t.Fatal(err)
	}
	for _, home := range []string{goHome, rustHome} {
		guide, err := os.Stat(filepath.Join(home, "AGENTS.md"))
		if err != nil || !os.SameFile(authored, guide) {
			t.Fatalf("%s did not retain the authored guide inode: %v", home, err)
		}
	}
	for _, skill := range []string{"project-check", "project-review"} {
		for _, home := range []string{goHome, rustHome} {
			if _, err := os.Stat(filepath.Join(home, "skills", skill, "SKILL.md")); err != nil {
				t.Fatal(err)
			}
		}
	}
	if warm := run(true); warm != rustHome {
		t.Fatalf("warm launch used %q, want %q", warm, rustHome)
	}
	stageRoot, err := paths.StagingRootForMode(project, mode)
	if err != nil {
		t.Fatal(err)
	}
	wantDigest, err := cache.TreeDigest(goHome)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := cache.TreeDigest(rustHome); err != nil || got != wantDigest {
		t.Errorf("Rust Codex home digest %s (%v), Go digest %s", got, err, wantDigest)
		for _, name := range []string{"config.toml", "skills/fixture/SKILL.md"} {
			goData, goErr := os.ReadFile(filepath.Join(goHome, name))
			rustData, rustErr := os.ReadFile(filepath.Join(rustHome, name))
			t.Logf("%s: Go %q (%v), Rust %q (%v)", name, goData, goErr, rustData, rustErr)
		}
	}
	for _, name := range []string{"auth.json", "history.jsonl", "sessions", "archived_sessions", "thread-writer-locks"} {
		actual, err := os.Stat(filepath.Join(rustHome, name))
		expected, nativeErr := os.Stat(filepath.Join(native, name))
		if err != nil || nativeErr != nil || !os.SameFile(actual, expected) {
			t.Errorf("Codex %s must refer to the native inode: %v, %v", name, err, nativeErr)
		}
	}
	inventory := func(stage string) map[string]map[string]map[string]any {
		t.Helper()
		var entries map[string]map[string]map[string]any
		data, err := os.ReadFile(filepath.Join(stage, ".staged.json"))
		if err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(data, &entries); err != nil {
			t.Fatal(err)
		}
		for _, target := range entries {
			for _, fields := range target {
				delete(fields, "mtime")
			}
		}
		return entries
	}
	wantInventory := inventory(goStage)
	if got := inventory(stageRoot); !reflect.DeepEqual(got, wantInventory) {
		t.Fatalf("Rust Codex inventory %v, Go inventory %v", got, wantInventory)
	}
	if recording {
		projectHash, err := paths.ProjectPathHash(project)
		if err != nil {
			t.Fatal(err)
		}
		projectState := filepath.Join(os.Getenv("AGENTPACK_HOME"), "projects", projectHash)
		normalize := strings.NewReplacer(goHome, "$BUNDLE", project, "$ROOT/project", native, "$NATIVE", goStage, "$STAGE", projectState, "$PROJECT_STATE")
		recordLaunchObservation(t, normalize, args, wantArgs, fakeScript, "CODEX_PATH", "codex", mode, wantDigest,
			wantInventory, map[string]bool{"direct_mcp": withMCP})
		tree := map[string]string{}
		if err := filepath.WalkDir(goHome, func(path string, entry fs.DirEntry, err error) error {
			if err != nil || entry.IsDir() {
				return err
			}
			name, err := filepath.Rel(goHome, path)
			if err != nil {
				return err
			}
			if entry.Type()&os.ModeSymlink != 0 {
				link, err := os.Readlink(path)
				tree[name] = "link:" + normalize.Replace(link)
				return err
			}
			body, err := os.ReadFile(path)
			if err != nil {
				return err
			}
			if name != "history.jsonl" {
				body = []byte(normalize.Replace(string(body)))
			}
			info, err := entry.Info()
			if err != nil {
				return err
			}
			tree[name] = fmt.Sprintf("%t:%x", info.Mode().Perm()&0111 != 0, sha256.Sum256(body))
			return nil
		}); err != nil {
			t.Fatal(err)
		}
		recordGoParity(t, "codex.json", []any{tree})
	}
	if withMCP {
		const relative = "plugins/agentpack-bundle/mcp-code-servers.json"
		want, goErr := os.ReadFile(filepath.Join(goStage, relative))
		got, rustErr := os.ReadFile(filepath.Join(stageRoot, relative))
		if goErr != nil || rustErr != nil || !bytes.Equal(got, want) {
			t.Fatalf("Rust code-mode MCP %s (%v), Go %s (%v)", got, rustErr, want, goErr)
		}
		recordGoParity(t, "code.json", []string{string(want)})
	}
	if mode != "default" {
		assertRustPreflightMaterialization(t, binary, project, mode, "codex")
	}
	if mode == "default" && !withMCP {
		leased, release, err := codex.LeaseHome(project, mode)
		if err != nil || leased != rustHome {
			t.Fatalf("Go could not lease the Rust Codex home %q: %v", leased, err)
		}
		t.Cleanup(func() {
			if release != nil {
				_ = release()
			}
		})
		old := filepath.Join(filepath.Dir(rustHome), "g-4294967295")
		if err := os.Mkdir(old, 0700); err != nil {
			t.Fatal(err)
		}
		write(fake, `#!/bin/sh
for i in 1 2 3 4 5 6 7 8 9 10; do
    [ ! -e "$FIXTURE_RECLAIM_HOME" ] && break
    sleep 0.1
done
[ ! -e "$FIXTURE_RECLAIM_HOME" ] || exit 127
printf '%s\0' "$PWD" "$CODEX_HOME" "$@"
`, 0700)
		t.Setenv("FIXTURE_RECLAIM_HOME", old)
		write(filepath.Join(native, "config.toml"), config+"\nmodel_reasoning_effort = 'high'\n", 0644)
		updated := run(false)
		if updated == rustHome {
			t.Fatal("rebuild kept the previous Codex home")
		}
		if _, err := os.Stat(rustHome); err != nil {
			t.Fatalf("Rust reclaimed a Codex home leased by Go: %v", err)
		}
		if err := release(); err != nil {
			t.Fatal(err)
		}
		release = nil
		t.Setenv("FIXTURE_RECLAIM_HOME", rustHome)
		if warm := run(true); warm != updated {
			t.Fatalf("reclamation changed the selected Codex home from %q to %q", updated, warm)
		}
		t.Run("terminal_lifecycle", func(t *testing.T) {
			testCodexTerminalLifecycle(t, binary, project, native, fake)
		})
	}
}

func testCodexTerminalLifecycle(t *testing.T, rust, project, native, fake string) {
	t.Helper()
	t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", os.Getenv("AGENTPACK_RUST_CODEX"))
	write := func(path, contents string, permissions os.FileMode) {
		t.Helper()
		if err := os.WriteFile(path, []byte(contents), permissions); err != nil {
			t.Fatal(err)
		}
	}
	const fresh = `{"OPENAI_API_KEY":"synthetic-login"}`
	write(filepath.Join(native, "config.toml"), "notify = ['fixture-notify', 'done']\n", 0600)
	write(fake, `#!/bin/sh
printf '%s\0' "$CODEX_HOME" "$@"
[ -z "$AGENTPACK_SESSION_ID$AGENTPACK_SESSION_WORKER" ] || exit 99
case "$*" in
  *'login --device-auth')
    [ ! -e "$CODEX_HOME/auth.json" ] && [ -f "$CODEX_HOME/config.toml" ] || exit 99
    printf '%s' '{"OPENAI_API_KEY":"synthetic-login"}' > "$CODEX_HOME/auth.json" ;;
  *'exec') rm "$CODEX_HOME/auth.json"; exit 23 ;;
  *'logout') rm "$CODEX_HOME/auth.json" ;;
esac
`, 0700)
	goHost := CompiledGoCLI(t)
	for _, host := range []struct{ name, path string }{{"go", goHost}, {"rust", rust}} {
		t.Run(host.name, func(t *testing.T) {
			t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
			t.Setenv("AGENTPACK_SESSION_WORKER", "1")
			t.Setenv("AGENTPACK_SESSION_ID", "session-codex-fixture")
			apHome := os.Getenv("AGENTPACK_HOME")
			session := filepath.Join(apHome, "network", "sessions", "session-codex-fixture")
			if err := os.MkdirAll(session, 0700); err != nil {
				t.Fatal(err)
			}
			receipt := filepath.Join(session, "environment")
			if err := os.Remove(receipt); err != nil && !os.IsNotExist(err) {
				t.Fatal(err)
			}
			shared := filepath.Join(apHome, "shared", "codex", "auth.json")
			marker := filepath.Join(filepath.Dir(shared), "logged-out")
			auth := filepath.Join(native, "auth.json")
			const old = `{"OPENAI_API_KEY":"synthetic-original"}`
			write(auth, old, 0600)
			write(shared, old, 0600)
			launch := func(status int, args ...string) []string {
				t.Helper()
				cmd := exec.CommandContext(t.Context(), host.path, append([]string{"--workspace", project, "--no-progress", "codex"}, args...)...)
				var diagnostics bytes.Buffer
				cmd.Stderr = &diagnostics
				out, err := cmd.Output()
				if got := cmd.ProcessState; got == nil || got.ExitCode() != status {
					t.Fatalf("Codex %q: %v, %s", args, err, diagnostics.Bytes())
				}
				return strings.Split(strings.TrimSuffix(string(out), "\x00"), "\x00")
			}
			read := func(path string) string {
				t.Helper()
				data, err := os.ReadFile(path)
				if err != nil {
					t.Fatal(err)
				}
				return string(data)
			}
			absent := func(path string) {
				t.Helper()
				if _, err := os.Lstat(path); !os.IsNotExist(err) {
					t.Fatalf("expected %s to be absent: %v", path, err)
				}
			}
			expectNotify := func(fields []string, args ...string) {
				t.Helper()
				if len(fields) < 3 || fields[1] != "-c" || !reflect.DeepEqual(fields[3:], args) {
					t.Fatalf("Codex argv = %q, want notify followed by %q", fields, args)
				}
				var notify []string
				want := []string{host.path, "hook-exec", "session-state", "--target", "codex", "--session", "session-codex-fixture", "--state", "idle", "--", "fixture-notify", "done"}
				if err := json.Unmarshal([]byte(strings.TrimPrefix(fields[2], "notify=")), &notify); err != nil || !reflect.DeepEqual(notify, want) {
					t.Fatalf("notify = %q, want %q (%v)", notify, want, err)
				}
			}
			status := launch(0, "login", "status")
			expectNotify(status, "login", "status")
			var environment struct{ Stamp, Digest string }
			if err := json.Unmarshal([]byte(read(receipt)), &environment); err != nil || environment.Stamp == "" || len(environment.Digest) != 64 {
				t.Fatalf("terminal launch did not record its selected environment: %v", err)
			}
			if got := read(filepath.Join(status[0], "auth.json")); got != old {
				t.Fatal("login status did not use the staged credential")
			}
			failed := launch(23, "exec")
			expectNotify(failed, "exec")
			if got := read(filepath.Join(failed[0], "auth.json")); got != old {
				t.Fatal("failed exec did not restore the staged credential link")
			}
			launch(0, "logout")
			absent(auth)
			absent(shared)
			if read(marker) != "logout\n" {
				t.Fatal("logout did not persist its marker")
			}
			login := launch(0, "login", "--device-auth")
			if len(login) != 3 || login[0] == status[0] || !reflect.DeepEqual(login[1:], []string{"login", "--device-auth"}) {
				t.Fatalf("Codex login did not use the isolated plan: %q", login)
			}
			absent(login[0])
			absent(marker)
			if read(auth) != fresh {
				t.Fatal("isolated login did not publish its synthetic credentials")
			}
		})
	}
}
