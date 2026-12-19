package integration

import (
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/cache/indexdb"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/pelletier/go-toml/v2"
)

var parityHomeDirs = []string{
	"HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "AGENTPACK_HOME", "AGENTPACK_STAGING_ROOT",
	"AGENTPACK_CONTINUITY_HOME", "AGENTPACK_TEST_HOME",
	"XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR",
	"CODEX_HOME", "CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "CURSOR_HOME", "CURSOR_CONFIG_DIR", "CURSOR_DATA_DIR",
	"GROK_HOME", "OPENCODE_CONFIG_DIR", "OPENCODE_DATA_DIR", "OPENCODE_HOME", "OPENCODE_STATE_DIR",
	"PI_CODING_AGENT_DIR", "PI_CONFIG_DIR", "OMP_HOME", "OMP_CONFIG_DIR",
	"AGY_HOME", "ANTIGRAVITY_HOME", "GEMINI_CLI_HOME", "GEMINI_HOME", "GH_CONFIG_DIR",
}

func isolateParityHomes(t *testing.T, root string) func(*testing.T) {
	t.Helper()
	if library := os.Getenv("AGENTPACK_RUST_PM"); library != "" && os.Getenv("AGENTPACK_LIB_PM") == "" {
		t.Setenv("AGENTPACK_LIB_PM", library)
	}
	canonical := func(t *testing.T, path string) string {
		t.Helper()
		resolved, err := filepath.EvalSymlinks(path)
		if err != nil {
			t.Fatal(err)
		}
		return resolved
	}
	account, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	home := canonical(t, account.HomeDir)
	root = canonical(t, root)
	for _, key := range parityHomeDirs {
		path := filepath.Join(root, key)
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv(key, path)
	}
	for _, key := range []string{"CODEX_CONFIG", "OPENCODE_CONFIG", "OPENCODE_CONFIG_CONTENT", "PI_CONFIG_FILES", "PI_PROFILE", "OMP_PROFILE", "GITHUB_TOKEN", "GH_TOKEN"} {
		t.Setenv(key, "")
	}
	return func(t *testing.T) {
		t.Helper()
		for _, key := range parityHomeDirs {
			path := canonical(t, os.Getenv(key))
			relative, err := filepath.Rel(root, path)
			inHome, homeErr := filepath.Rel(home, path)
			if err != nil || relative == "." || !filepath.IsLocal(relative) || homeErr == nil && filepath.IsLocal(inHome) {
				t.Fatalf("%s must resolve inside the parity fixture: %q", key, path)
			}
		}
	}
}

func setParityAgentpackHome(t *testing.T, root, name string) {
	t.Helper()
	home := filepath.Join(root, name)
	if err := os.MkdirAll(home, 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_HOME", home)
}

func TestRustCLIGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the real PM dylib")
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	assertHomes := isolateParityHomes(t, root)
	rust := filepath.Join(root, "ap"+filepath.Ext(host))
	copyParityFile(t, host, rust, 0700)
	target := filepath.Join(root, "agentpack-libs", "pm", "1.2.3", rustParityLibraryName("pm"))
	if err := os.MkdirAll(filepath.Dir(target), 0700); err != nil {
		t.Fatal(err)
	}
	libraryBytes := copyParityFile(t, library, target, 0700)
	pin := map[string]any{"abi_major": 1, "libraries": []any{map[string]any{
		"name": "pm", "version": "1.2.3", "sha256": map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(libraryBytes))},
	}}}
	pinData, err := json.Marshal(pin)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), pinData, 0600); err != nil {
		t.Fatal(err)
	}
	if db := os.Getenv("AGENTPACK_RUST_DB"); db != "" {
		installProjectParityLibrary(t, root, "db", db)
	}
	harnessLibraries := map[string]string{}
	for _, target := range []string{"agy", "claude", "codex", "cursor", "grok", "omp", "opencode"} {
		library := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(target))
		harnessLibraries[target] = library
		if library != "" {
			appendLaunchLibrary(t, rust, "harness_"+target, library)
		}
	}
	claudeLibrary := harnessLibraries["claude"]
	if runtime.GOOS != "windows" {
		fake := filepath.Join(root, "classic-opencode")
		if err := os.WriteFile(fake, []byte("#!/bin/sh\nexit 1\n"), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("OPENCODE_PATH", fake)
	}
	assertHomes(t)
	version, err := exec.CommandContext(t.Context(), rust, "--version").Output()
	if err != nil {
		t.Fatal(err)
	}
	goHost := CompiledGoCLI(t)
	t.Setenv("NO_COLOR", "1")
	t.Setenv("__FANG_TEST_WIDTH", "120")
	workspace := filepath.Join(root, "project")
	fixture := filepath.Join(workspace, "fixture")
	if err := os.MkdirAll(fixture, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fixture, "SKILL.md"), []byte("---\nname: fixture\ndescription: Hello\n---\nhi\n"), 0600); err != nil {
		t.Fatal(err)
	}
	type result struct {
		code           int
		stdout, stderr string
	}
	run := func(t *testing.T, exe string, args []string) result {
		t.Helper()
		assertHomes(t)
		cmd := exec.CommandContext(t.Context(), exe, args...)
		cmd.Dir = workspace
		var stdout, stderr bytes.Buffer
		cmd.Stdout, cmd.Stderr = &stdout, &stderr
		var code int
		if err := cmd.Run(); err != nil {
			var status *exec.ExitError
			if !errors.As(err, &status) {
				t.Fatalf("%s %v: %v", exe, args, err)
			}
			code = status.ExitCode()
		}
		return result{code, stdout.String(), stderr.String()}
	}
	type cliRecording struct {
		Args     []string `json:"args"`
		ExitCode int      `json:"exit_code"`
		Stdout   string   `json:"stdout"`
		Stderr   string   `json:"stderr"`
		Manifest string   `json:"manifest,omitempty"`
		Lock     string   `json:"lock,omitempty"`
	}
	observe := func(args []string, result result, aliases ...string) cliRecording {
		replace := strings.NewReplacer(append(aliases, root, "$ROOT")...)
		normalized := make([]string, len(args))
		for i, arg := range args {
			normalized[i] = replace.Replace(arg)
		}
		return cliRecording{Args: normalized, ExitCode: result.code, Stdout: replace.Replace(result.stdout), Stderr: replace.Replace(result.stderr)}
	}
	compare := func(t *testing.T, args []string, got, want result) {
		t.Helper()
		if got != want {
			t.Errorf("%q\nRust exit %d: stdout %q stderr %q\nGo exit %d: stdout %q stderr %q", args, got.code, got.stdout, got.stderr, want.code, want.stdout, want.stderr)
		}
	}
	t.Run("harness_registry", func(t *testing.T) {
		if runtime.GOOS == "windows" || harnessLibraries["cursor"] == "" {
			t.Skip("requires Unix and the pinned Cursor library")
		}
		setParityAgentpackHome(t, root, "harness-registry-home")
		project := t.TempDir()
		for file, body := range map[string]string{
			"agentpack.toml": "name = 'fixture'\n",
			"pack.lock":      "lockfile_version = 2\n",
			"cursor-fixture": "#!/bin/sh\nexit 1\n",
		} {
			if err := os.WriteFile(filepath.Join(project, file), []byte(body), 0600); err != nil {
				t.Fatal(err)
			}
		}
		fake := filepath.Join(project, "cursor-fixture")
		t.Setenv("CURSOR_AGENT_PATH", " "+fake+" ")
		type registryReport struct {
			Target         string                    `json:"target"`
			Capabilities   map[string]string         `json:"capabilities"`
			Inheritance    []string                  `json:"inheritance"`
			ExpectedTarget environment.ReceiptTarget `json:"expected_target"`
		}
		inspect := func(binary string) registryReport {
			t.Helper()
			actual := run(t, binary, []string{"--workspace", project, "preflight", "--json", "--target", "cursor"})
			var report registryReport
			if err := json.Unmarshal([]byte(actual.stdout), &report); err != nil || actual.code != 0 {
				t.Fatalf("Cursor target preflight: %+v (%v)", actual, err)
			}
			return report
		}
		want := inspect(goHost)
		if got := inspect(rust); len(want.Capabilities) != 7 || want.Target != "cursor" || want.ExpectedTarget.ExecutableIdentity == "" || !reflect.DeepEqual(got, want) {
			t.Fatalf("harness registry differs: Go %+v, Rust %+v", want, got)
		}
		recordGoParity(t, "registry.json", []registryReport{want})
	})
	t.Run("front_end", func(t *testing.T) {
		setParityAgentpackHome(t, root, "help-home")
		data, err := os.ReadFile(filepath.Join("..", "internal", "cli", "testdata", "commands.txt"))
		if err != nil {
			t.Fatal(err)
		}
		matrix := [][]string{nil, {"--version"}, {"-V"}, {"--bogus"}, {"--project-root"}, {"fffffffff"}, {"init", "--version"}, {"--proxy", "init"}, {"--quiet=maybe"}, {"help", "mcp", "add"}, {"ap"}, {"ap", "extra-argument"}, {"__complete", "mo"}, {"__complete", "mcp", "add", "--u"}, {"__completeNoDesc", "co"}}
		for _, line := range strings.Split(strings.TrimSpace(string(data)), "\n") {
			words := strings.Fields(strings.TrimSuffix(strings.TrimSuffix(line, " (hidden)"), " (alias)"))
			if strings.HasPrefix(words[len(words)-1], "--") {
				continue
			}
			matrix = append(matrix, append(slices.Clone(words[1:]), "--help"))
		}
		matrix = append(matrix, []string{"help", "--help"}, []string{"completion", "--help"})
		for _, shell := range []string{"bash", "fish", "powershell", "zsh"} {
			matrix = append(matrix, []string{"completion", shell, "--help"})
			matrix = append(matrix, []string{"completion", shell}, []string{"completion", shell, "--no-descriptions"})
		}
		var replay []cliRecording
		var replayMu sync.Mutex
		recording := goParityFixtureDir(t) != ""
		t.Cleanup(func() {
			slices.SortFunc(replay, func(a, b cliRecording) int { return slices.Compare(a.Args, b.Args) })
			recordGoParity(t, "front-end.json", replay)
		})
		for _, args := range matrix {
			name := strings.Join(args, " ")
			if name == "" {
				name = "bare"
			}
			t.Run(name, func(t *testing.T) {
				t.Parallel()
				got, want := run(t, rust, args), run(t, goHost, args)
				if len(args) == 1 && (args[0] == "--version" || args[0] == "-V") {
					if want.stdout != "agentpack "+cli.Version+"\n" || got.stdout != string(version) {
						t.Fatalf("version flags disagree with the host version: Go %q, Rust %q", want.stdout, got.stdout)
					}
					want.stdout = string(version)
				}
				compare(t, args, got, want)
				if recording {
					recorded := observe(args, want)
					if len(args) == 1 && (args[0] == "--version" || args[0] == "-V") {
						recorded.Stdout = "$VERSION"
					}
					replayMu.Lock()
					replay = append(replay, recorded)
					replayMu.Unlock()
				}
			})
		}
	})
	t.Run("pack_status", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("requires pinned DB")
		}
		setParityAgentpackHome(t, root, "pack-status-home")
		t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
		t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
		checkout, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		git := func(args ...string) {
			t.Helper()
			cmd := exec.CommandContext(t.Context(), "git", args...)
			cmd.Dir = checkout
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("git %v: %v %s", args, err, out)
			}
		}
		git("init", "-q")
		git("remote", "add", "origin", "https://github.com/fixture/pack.git")
		args := []string{"--workspace", checkout, "pack"}
		var outputs []cliRecording
		t.Cleanup(func() { recordGoParity(t, "commands.json", outputs) })
		check := func(t *testing.T, location string) {
			t.Helper()
			want, got := run(t, goHost, args), run(t, rust, args)
			if want.code != 0 || !strings.Contains(want.stdout, "Location: "+location+"\n") {
				t.Fatalf("Go pack status: %+v", want)
			}
			compare(t, args, got, want)
			outputs = append(outputs, observe(args, want, checkout, "$ROOT/pack-checkout"))
		}
		t.Run("no_pack", func(t *testing.T) { check(t, "none (none)") })
		manifest := filepath.Join(checkout, "agentpack.toml")
		if err := os.WriteFile(manifest, []byte("name = 'fixture'\n"), 0600); err != nil {
			t.Fatal(err)
		}
		t.Run("repo", func(t *testing.T) { check(t, "repo (ejected)") })
		if err := os.Remove(manifest); err != nil {
			t.Fatal(err)
		}
		store, err := state.Open(os.Getenv("AGENTPACK_HOME"))
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		const key = "github.com/fixture/pack"
		if err := store.PutProjectPack(t.Context(), state.ProjectPack{Key: key, Location: "agentpack", Name: "fixture", AgentpackID: registry.KeyedProjectID(key)}); err != nil {
			t.Fatal(err)
		}
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "pack-state.json", goParitySeedRows(t, store.DB, "project_packs", "key,location,agentpack_id,name"))
		}
		t.Run("folded", func(t *testing.T) { check(t, "agentpack (folded)") })
		if os.Getenv("AGENTPACK_RUST_PM") != "" {
			write := func(name, data string) {
				t.Helper()
				if err := os.WriteFile(filepath.Join(checkout, name), []byte(data), 0600); err != nil {
					t.Fatal(err)
				}
			}
			write("agentpack.toml", "name = 'fixture'\nversion = '0.0.1'\n")
			write("pack.lock", "lockfile_version = 2\n[meta]\nname = 'fixture'\nversion = '0.0.1'\n")
			lib, err := registry.New(os.Getenv("AGENTPACK_HOME"))
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = lib.Close() })
			input, err := registry.ProjectCapture(checkout, checkout, "", "")
			if err != nil {
				t.Fatal(err)
			}
			input.ID = registry.KeyedProjectID(key)
			input.Project = "/fixture/pack"
			input.SourceNode = "fixture-pack-node"
			input.CreatedAt = time.Unix(1, 0)
			if _, _, err := lib.Capture(input); err != nil {
				t.Fatal(err)
			}
			if goParityFixtureDir(t) != "" {
				var seed []string
				for _, columns := range [][2]string{{"registry_objects", "digest,body"}, {"registry_names", "digest,body"}, {"registry_heads", "agentpack_id,body"}} {
					seed = append(seed, goParitySeedRows(t, store.DB, columns[0], columns[1])...)
				}
				recordGoParity(t, "library-state.json", seed)
			}
			t.Run("matches_library_head", func(t *testing.T) { check(t, "agentpack (folded)") })
			write("agentpack.toml", "name = 'edited'\nversion = '0.0.1'\n")
			t.Run("checkout_conflict", func(t *testing.T) { check(t, "agentpack (conflict)") })
		}
	})
	t.Run("first_git_install", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("requires pinned DB")
		}
		t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
		t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
		checkout := filepath.Join(root, "first-install")
		source := filepath.Join(checkout, "tools", "example")
		if err := os.MkdirAll(source, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: example\ndescription: Fixture skill\n---\n"), 0600); err != nil {
			t.Fatal(err)
		}
		const key = "github.com/fixture/fold"
		git := func(directory string, args ...string) {
			t.Helper()
			cmd := exec.CommandContext(t.Context(), "git", args...)
			cmd.Dir = directory
			if out, err := cmd.CombinedOutput(); err != nil {
				t.Fatalf("git %v: %v %s", args, err, out)
			}
		}
		git(checkout, "init", "-q")
		var outputs []cliRecording
		t.Cleanup(func() { recordGoParity(t, "commands.json", outputs) })
		for _, host := range []struct{ exe, name string }{{goHost, "fold-go-home"}, {rust, "fold-rust-home"}} {
			setParityAgentpackHome(t, root, host.name)
			home := os.Getenv("AGENTPACK_HOME")
			args := []string{"--workspace", checkout, "--quiet", "add", "./tools/example"}
			result := run(t, host.exe, args)
			if result.code != 0 {
				t.Fatalf("%s first install: %+v", host.name, result)
			}
			if host.exe == goHost {
				outputs = append(outputs, observe(args, result))
			}
			for _, name := range []string{"agentpack.toml", "pack.lock"} {
				if _, err := os.Lstat(filepath.Join(checkout, name)); !errors.Is(err, os.ErrNotExist) {
					t.Fatalf("first install put %s in the checkout: %v", name, err)
				}
			}
			git(checkout, "remote", "add", "origin", "https://"+key+".git")
			args = []string{"--workspace", checkout, "pack"}
			result = run(t, host.exe, args)
			if result.code != 0 || !strings.Contains(result.stdout, "Key: "+key+"\nLocation: agentpack (folded)") {
				t.Fatalf("%s could not promote the local pack: %+v", host.name, result)
			}
			if host.exe == goHost {
				outputs = append(outputs, observe(args, result))
			}
			store, err := registry.New(home)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = store.Close() })
			pack, err := store.StateStore().ProjectPack(t.Context(), key)
			if err != nil || pack.Location != "agentpack" || pack.AgentpackID != registry.KeyedProjectID(key) {
				t.Fatalf("folded pack state: %+v, %v", pack, err)
			}
			_, revs, err := store.Get(pack.AgentpackID)
			if err != nil || len(revs) != 1 || !strings.Contains(revs[0].Manifest, "tools/example") {
				t.Fatalf("Go rejected folded revision: %+v, %v", revs, err)
			}
			definition := paths.FoldedPackRoot(home, key)
			if host.exe == goHost {
				recordGoParity(t, "folded.json", []string{key, pack.AgentpackID, filepath.Base(definition)})
			}
			binding, found, err := environment.LoadBinding(checkout)
			if err != nil || !found || binding.DefinitionRoot != definition || binding.FolderID == "" {
				t.Fatalf("folded binding: %+v, %v", binding, err)
			}
			stamp, err := os.ReadFile(filepath.Join(definition, ".project-pack"))
			if err != nil || !strings.HasPrefix(string(stamp), revs[0].ID+" ") {
				t.Fatalf("missing folded pack stamp: %v", err)
			}
			fresh := filepath.Join(root, host.name+"-fresh")
			if err := os.MkdirAll(filepath.Join(fresh, "subfolder"), 0700); err != nil {
				t.Fatal(err)
			}
			git(fresh, "init", "-q")
			git(fresh, "remote", "add", "origin", "https://"+key+".git")
			args = []string{"--workspace", filepath.Join(fresh, "subfolder"), "--quiet", "list"}
			result = run(t, host.exe, args)
			if result.code != 0 {
				t.Fatalf("%s could not reopen its folded definition from a fresh checkout: %+v", host.name, result)
			}
			if host.exe == goHost {
				outputs = append(outputs, observe(args, result, home, "$ROOT/fold-home", fresh, "$ROOT/fresh"))
			}
			git(checkout, "remote", "remove", "origin")
		}
	})
	t.Run("pack_moves", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("requires pinned DB")
		}
		t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
		t.Setenv("GIT_CONFIG_NOSYSTEM", "1")
		t.Setenv("GIT_AUTHOR_DATE", "2025-01-01T00:00:00Z")
		t.Setenv("GIT_COMMITTER_DATE", "2025-01-01T00:00:00Z")
		for _, host := range []struct{ exe, name string }{{goHost, "move-go"}, {rust, "move-rust"}} {
			t.Run(host.name, func(t *testing.T) {
				setParityAgentpackHome(t, root, host.name+"-home")
				checkout := filepath.Join(root, host.name)
				if err := os.Mkdir(checkout, 0700); err != nil {
					t.Fatal(err)
				}
				git := func(args ...string) string {
					t.Helper()
					cmd := exec.CommandContext(t.Context(), "git", args...)
					cmd.Dir = checkout
					out, err := cmd.CombinedOutput()
					if err != nil {
						t.Fatalf("git %v: %v %s", args, err, out)
					}
					return string(out)
				}
				git("init", "-q", "--template=", "-b", "main")
				git("remote", "add", "origin", "https://github.com/fixture/moves.git")
				const definition = "name = 'fixture'\nversion = '0.0.1'\n"
				const pins = "lockfile_version = 2\n[meta]\nname = 'fixture'\nversion = '0.0.1'\n"
				for name, text := range map[string]string{"agentpack.toml": definition, "pack.lock": pins} {
					if err := os.WriteFile(filepath.Join(checkout, name), []byte(text), 0600); err != nil {
						t.Fatal(err)
					}
				}
				git("add", "--", "agentpack.toml", "pack.lock")
				git("-c", "core.logAllRefUpdates=false", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Author project pack")
				if err := os.WriteFile(filepath.Join(checkout, "unrelated"), []byte("staged independently\n"), 0600); err != nil {
					t.Fatal(err)
				}
				git("add", "--", "unrelated")
				record := host.exe == goHost && goParityFixtureDir(t) != ""
				if record {
					files := map[string][]byte{}
					if err := filepath.WalkDir(checkout, func(path string, entry fs.DirEntry, err error) error {
						if err != nil || entry.IsDir() {
							return err
						}
						name, err := filepath.Rel(checkout, path)
						if err != nil {
							return err
						}
						name = filepath.ToSlash(name)
						if name == ".git/COMMIT_EDITMSG" {
							return nil
						}
						files[name], err = os.ReadFile(path)
						return err
					}); err != nil {
						t.Fatal(err)
					}
					recordGoParity(t, "checkout.json", []map[string][]byte{files})
				}
				var observations []cliRecording
				if host.exe == goHost {
					t.Cleanup(func() { recordGoParity(t, "commands.json", observations) })
				}
				move := func(action, location string) {
					t.Helper()
					args := []string{"--workspace", checkout, "pack", action}
					result := run(t, host.exe, args)
					if host.exe == goHost {
						observations = append(observations, observe(args, result, checkout, "$ROOT/move-pack", os.Getenv("AGENTPACK_HOME"), "$ROOT/move-home"))
					}
					if result.code != 0 || !strings.Contains(result.stdout, "Location: "+location+"\n") {
						t.Fatalf("%s: %+v", action, result)
					}
				}
				if host.exe == rust {
					store, err := registry.New(os.Getenv("AGENTPACK_HOME"))
					if err != nil {
						t.Fatal(err)
					}
					if err := store.BeginPackFold(registry.PackFold{Key: "github.com/fixture/moves", Directory: checkout}, registry.Revision{}); err != nil {
						t.Fatal(err)
					}
					if goParityFixtureDir(t) != "" {
						files := captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), "registry", "transactions"), "transactions", strings.NewReplacer(checkout, "$ROOT/move-pack"))
						recordGoParity(t, "journal.json", files)
					}
					if err := store.Close(); err != nil {
						t.Fatal(err)
					}
				}
				move("fold", "agentpack (folded)")
				if got := git("diff", "--cached", "--name-status", "--", "agentpack.toml", "pack.lock"); got != "D\tagentpack.toml\nD\tpack.lock\n" {
					t.Fatalf("fold must stage both removals: %q", got)
				}
				if record {
					index, err := os.ReadFile(filepath.Join(checkout, ".git", "index"))
					if err != nil {
						t.Fatal(err)
					}
					db, err := state.OpenReadOnly(os.Getenv("AGENTPACK_HOME"))
					if err != nil {
						t.Fatal(err)
					}
					t.Cleanup(func() { _ = db.Close() })
					seed := goParitySeedRows(t, db, "project_packs", "key,location,agentpack_id,name")
					var body []byte
					if err := db.QueryRow("SELECT body FROM registry_objects").Scan(&body); err != nil {
						t.Fatal(err)
					}
					var revision registry.Revision
					if err := json.Unmarshal(body, &revision); err != nil {
						t.Fatal(err)
					}
					revision.Project = "/fixture/move-pack"
					revision.SourceNode = "fixture-node"
					revision.CreatedAt = time.Unix(1, 0).UTC()
					body, err = json.Marshal(revision)
					if err != nil {
						t.Fatal(err)
					}
					seed = append(seed, fmt.Sprintf("INSERT INTO registry_objects(digest,body) VALUES ('%x','%s')", sha256.Sum256(body), strings.ReplaceAll(string(body), "'", "''")))
					recordGoParity(t, "folded-state.json", seed)
					recordGoParity(t, "folded-index.json", [][]byte{index})
				}
				move("eject", "repo (ejected)")
				if got := git("show", ":unrelated"); got != "staged independently\n" {
					t.Fatalf("pack moves changed an unrelated staged file: %q", got)
				}
				for _, name := range []string{"agentpack.toml", "pack.lock"} {
					if _, err := os.ReadFile(filepath.Join(checkout, name)); err != nil {
						t.Fatal(err)
					}
					if git("show", ":"+name) == "" {
						t.Fatalf("%s not staged", name)
					}
				}
				store, err := registry.New(os.Getenv("AGENTPACK_HOME"))
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = store.Close() })
				folds, err := store.PendingPackFolds()
				if err != nil || len(folds) != 0 {
					t.Fatalf("fold journal remains: %+v, %v", folds, err)
				}
				ejects, err := store.PendingPackEjects()
				if err != nil || len(ejects) != 0 {
					t.Fatalf("eject journal remains: %+v, %v", ejects, err)
				}
			})
		}
	})
	t.Run("preflight_source_identity", func(t *testing.T) {
		for target, library := range harnessLibraries {
			if library == "" {
				t.Skipf("set candidate %s library for a full preflight", target)
			}
		}
		setParityAgentpackHome(t, root, "source-identity-home")
		workspace := t.TempDir()
		const project = "description = 'Source identity fixture'\n" +
			"[modes.review]\nbase = 'all'\ndisable = ['mcp:local']\n" +
			"[mcp.servers.local]\ncommand = '/usr/bin/tool'\nargs = ['--password', 'example-secret', '--token=example-secret', 'first']\n" +
			"env = { FIXTURE = 'example-secret' }\ncwd = './bin/../server'\n" +
			"[mcp.servers.remote]\nurl = 'https://fixture:example-secret@example.invalid/api?token=example-secret&format=json'\n"
		writeDefinition := func(manifest string) {
			t.Helper()
			if err := os.WriteFile(paths.ManifestPath(workspace), []byte(manifest), 0600); err != nil {
				t.Fatal(err)
			}
		}
		writeDefinition(project)
		contractPath := filepath.Join(workspace, "contract.json")
		contract := []byte("{\"schema_version\":1,\"requirements\":[],\"unknown_required\":\"allow\"}")
		if err := os.WriteFile(contractPath, contract, 0600); err != nil {
			t.Fatal(err)
		}
		lock := lockfile.EmptyForProject(workspace)
		tree := []mcp.NPMTreeEntry{{Path: "node_modules/fixture", Version: "1.0.0", Integrity: "sha512-fixture", OS: []string{"linux", "darwin"}}}
		lock.MCPServers = []mcp.LockedServer{{Name: "locked", Source: "manifest", Launcher: mcp.LauncherNPM, Status: mcp.Pinned,
			Package: "fixture", Version: "1.0.0", Bin: "cli.js", TreeDigest: mcp.TreeDigest(tree), Tree: tree}}
		if err := lock.Save(workspace); err != nil {
			t.Fatal(err)
		}
		args := []string{"--workspace", workspace, "--mode", "review", "preflight", "--json"}
		identity := func() string {
			t.Helper()
			var ids []string
			for _, host := range []string{goHost, rust} {
				result := run(t, host, args)
				var report struct {
					SourceID string `json:"source_identity"`
				}
				if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || !strings.HasPrefix(report.SourceID, "sha256-source-v1:") {
					t.Fatalf("%s did not report a source identity: exit %d, stderr %q (%v)", filepath.Base(host), result.code, result.stderr, err)
				}
				ids = append(ids, report.SourceID)
			}
			if ids[0] != ids[1] {
				t.Fatalf("Go source identity %s; Rust %s", ids[0], ids[1])
			}
			return ids[0]
		}
		before := identity()
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "workspace.json", captureStagingReplayTree(t, workspace, "source-check", strings.NewReplacer()))
		}
		rotated := strings.ReplaceAll(project, "example-secret", "rotated-fixture-secret")
		writeDefinition(rotated)
		if changed := identity(); changed != before {
			t.Fatalf("rotating MCP credentials changed source identity: %s to %s", before, changed)
		}
		writeDefinition(strings.Replace(rotated, "'first'", "'second'", 1))
		changed := identity()
		if changed == before {
			t.Fatal("changing public arguments kept the same identity")
		}
		recordGoParity(t, "identities.json", []string{before, changed})
	})
	t.Run("targetless_packages", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			t.Skip("requires Unix artifact planning")
		}
		setParityAgentpackHome(t, root, "targetless-packages")
		project := filepath.Join(root, "targetless-preflight")
		if err := os.MkdirAll(filepath.Join(project, "fixture"), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(project, "agentpack.toml"), []byte("name = 'offline'\n[dependencies]\nfixture = { path = './fixture' }\n"), 0600); err != nil {
			t.Fatal(err)
		}
		copyParityFile(t, filepath.Join(fixture, "SKILL.md"), filepath.Join(project, "fixture", "SKILL.md"), 0644)
		if result := run(t, goHost, []string{"--workspace", project, "--no-progress", "lock"}); result.code != 0 {
			t.Fatalf("Go lock: %+v", result)
		}
		if err := environment.SaveBinding(environment.Binding{
			Environment: "offline", DefinitionRoot: project, WorkspaceRoot: project,
		}); err != nil {
			t.Fatal(err)
		}
		args := []string{"--workspace", project, "preflight", "--json"}
		reports := make([]environment.Report, 0, 2)
		for _, host := range []string{goHost, rust} {
			result := run(t, host, args)
			var report environment.Report
			if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || result.code != 0 || !report.OK || report.Skills != 1 || report.Environment != "offline" {
				t.Fatalf("%s targetless preflight: %+v (%v)", filepath.Base(host), result, err)
			}
			reports = append(reports, report)
		}
		packageArtifacts := func(report environment.Report) []environment.ArtifactRecord {
			return slices.DeleteFunc(slices.Clone(report.Artifacts), func(record environment.ArtifactRecord) bool {
				return record.Module != "fixture"
			})
		}
		want, got := packageArtifacts(reports[0]), packageArtifacts(reports[1])
		if reports[0].OverallStatus != reports[1].OverallStatus || len(want) != 1 || !reflect.DeepEqual(got, want) {
			t.Fatalf("targetless preflight differs: Go %s %+v, Rust %s %+v", reports[0].OverallStatus, want, reports[1].OverallStatus, got)
		}
		t.Run("cache_integrity", func(t *testing.T) {
			lock, err := lockfile.Load(project)
			if err != nil || len(lock.Packages) != 1 {
				t.Fatalf("fixture lock: %+v (%v)", lock, err)
			}
			entry, err := cache.EntryDir(lock.Packages[0].CacheKey)
			if err != nil {
				t.Fatal(err)
			}
			authored := filepath.Join(project, ".agents", "skills", "diagnose")
			if err := os.MkdirAll(authored, 0700); err != nil {
				t.Fatal(err)
			}
			copyParityFile(t, filepath.Join(fixture, "SKILL.md"), filepath.Join(authored, "SKILL.md"), 0644)
			compareCacheFailure := func() {
				t.Helper()
				inspect := func(binary string) (string, []environment.ArtifactRecord) {
					t.Helper()
					response := run(t, binary, args)
					var report environment.Report
					if err := json.Unmarshal([]byte(response.stdout), &report); err != nil || response.code != 5 || report.OK {
						t.Fatalf("%s accepted an invalid cache: %+v (%v)", filepath.Base(binary), response, err)
					}
					for _, finding := range report.Findings {
						if finding.Code == "CACHE_INTEGRITY" && finding.Severity == environment.SeverityError {
							return finding.Message, report.Artifacts
						}
					}
					t.Fatalf("%s did not describe invalid cache contents: %+v", filepath.Base(binary), report.Findings)
					return "", nil
				}
				wantMsg, want := inspect(goHost)
				gotMsg, got := inspect(rust)
				if wantMsg != gotMsg || len(want) != 3 || !reflect.DeepEqual(got, want) {
					t.Fatalf("cache diagnostics differ\nGo: %s %+v\nRust: %s %+v", wantMsg, want, gotMsg, got)
				}
			}
			if err := os.Rename(entry, entry+"-missing"); err != nil {
				t.Fatal(err)
			}
			compareCacheFailure()
			if err := os.Rename(entry+"-missing", entry); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(entry, "SKILL.md"), []byte("modified cache fixture"), 0644); err != nil {
				t.Fatal(err)
			}
			compareCacheFailure()
		})
	})
	t.Run("authored_preflight", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			t.Skip("requires Unix artifact planning")
		}
		setParityAgentpackHome(t, root, "authored-preflight")
		project := t.TempDir()
		for path, contents := range map[string]string{
			"agentpack.toml":                   "name = 'authored'\n[dependencies]\n",
			"pack.lock":                        "lockfile_version = 2\n",
			".agents/claude/agents/shared.md":  "Native agent.\n",
			".agents/agents/shared.md":         "---\nname: shared\ndescription: Shared agent\n---\n\nRead the fixture.\n",
			".agents/skills/fixture/SKILL.md":  "---\nname: fixture\ndescription: Shared skill\n---\n\nRead the fixture.\n",
			".agents/rules/nested/inspect.mdc": "---\nglobs: ['**/*.go']\n---\nRead the fixture.\n",
		} {
			path = filepath.Join(project, path)
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte(contents), 0600); err != nil {
				t.Fatal(err)
			}
		}
		args := []string{"--definition-root", project, "--workspace", project, "preflight", "--json"}
		inspect := func(binary string) environment.Report {
			t.Helper()
			result := run(t, binary, args)
			var report environment.Report
			if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || result.code != 0 || !report.OK {
				t.Fatalf("%s authored preflight: %+v (%v)", filepath.Base(binary), result, err)
			}
			report.Artifacts = slices.DeleteFunc(report.Artifacts, func(record environment.ArtifactRecord) bool {
				return record.Module != ".agents"
			})
			return report
		}
		want, got := inspect(goHost), inspect(rust)
		if len(want.Artifacts) != 6 || got.Skills != want.Skills || got.OverallStatus != want.OverallStatus || !reflect.DeepEqual(got.Artifacts, want.Artifacts) {
			t.Fatalf("authored preflight differs\nGo: %d %s %+v\nRust: %d %s %+v", want.Skills, want.OverallStatus, want.Artifacts, got.Skills, got.OverallStatus, got.Artifacts)
		}
	})
	t.Run("preflight_settings", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			t.Skip("requires Unix artifact planning")
		}
		setParityAgentpackHome(t, root, "preflight-settings")
		t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "1")
		project := t.TempDir()
		opencode := filepath.Join(project, "fixture-opencode")
		if err := os.WriteFile(opencode, []byte("#!/bin/sh\nprintf '0.1.0\\n'\n"), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("OPENCODE_PATH", opencode)
		seed := filepath.Join(os.Getenv("HOME"), ".grok", "config.toml")
		for path, contents := range map[string]string{
			filepath.Join(project, "agentpack.toml"): "name = 'settings'\n[dependencies]\n",
			filepath.Join(project, "pack.lock"):      "lockfile_version = 2\n",
			seed:                                     "[plugins]\nenabled = ['example']\n[fixture]\nsecret = 'preflight-seed-fixture-value'\nflag = true\ncount = 2\n",
		} {
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte(contents), 0600); err != nil {
				t.Fatal(err)
			}
		}
		t.Cleanup(func() { _ = os.Remove(seed) })
		inspect := func(binary string) []environment.ArtifactRecord {
			t.Helper()
			result := run(t, binary, []string{"--definition-root", project, "--workspace", project, "preflight", "--json"})
			var report environment.Report
			if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || result.code != 0 || !report.OK || strings.Contains(result.stdout, "preflight-seed-fixture-value") {
				t.Fatalf("%s settings preflight: %+v (%v)", filepath.Base(binary), result, err)
			}
			return slices.DeleteFunc(report.Artifacts, func(record environment.ArtifactRecord) bool {
				return !strings.HasPrefix(record.Kind, "settings_") && !strings.HasPrefix(record.Kind, "lsp_")
			})
		}
		want, got := inspect(goHost), inspect(rust)
		if len(want) != 11 || !reflect.DeepEqual(got, want) {
			t.Fatalf("planned settings differ\nGo: %+v\nRust: %+v", want, got)
		}
	})
	t.Run("preflight_claude_mcp", func(t *testing.T) {
		if runtime.GOOS == "windows" || claudeLibrary == "" {
			t.Skip("requires pinned Claude staging library on Unix")
		}
		setParityAgentpackHome(t, root, "preflight-claude-mcp")
		project := t.TempDir()
		binary := filepath.Join(project, "fixture-claude")
		if err := os.WriteFile(binary, []byte("#!/bin/sh\nexit 0\n"), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("CLAUDE_CODE_PATH", binary)
		for path, data := range map[string]string{
			"agentpack.toml": "name = 'mcp'\n[mcp.servers.local]\ncommand = 'bunx'\nargs = ['fixture-tool@latest', '--health']\n[mcp.servers.local.env]\nTOKEN = 'mcp-preflight-fixture-value'\n[mcp.servers.remote]\nurl = 'https://example.test/mcp'\n[mcp.enabled]\nremote = false\n",
			"pack.lock":      "lockfile_version = 2\n",
		} {
			if err := os.WriteFile(filepath.Join(project, path), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		dot := filepath.Join(project, ".agents")
		if err := os.Mkdir(dot, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dot, "mcp.json"), []byte(`{"mcpServers":{"authored":{"command":"authored-fixture"},"bad":{}}}`), 0600); err != nil {
			t.Fatal(err)
		}
		inspect := func(binary string) environment.Report {
			t.Helper()
			result := run(t, binary, []string{"--definition-root", project, "--workspace", project, "preflight", "--agent", "claude", "--json"})
			var report environment.Report
			if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || result.code != 0 || !report.OK || strings.Contains(result.stdout, "mcp-preflight-fixture-value") {
				t.Fatalf("%s MCP preflight: %+v (%v)", filepath.Base(binary), result, err)
			}
			return report
		}
		want, got := inspect(goHost), inspect(rust)
		if len(want.Artifacts) != 7 || got.OverallStatus != want.OverallStatus || !reflect.DeepEqual(got.Artifacts, want.Artifacts) {
			t.Fatalf("MCP preflight differs\nGo: %s %+v\nRust: %s %+v", want.OverallStatus, want.Artifacts, got.OverallStatus, got.Artifacts)
		}

		command := "bunx"
		entry := mcp.Entry{Source: mcp.Manifest, Server: mcp.Server{
			Command: &command, Args: []string{"fixture-tool@latest", "--health"},
		}}
		pin := mcp.Describe("local", entry)
		pin.Status, pin.Version = mcp.Pinned, "1.2.3"
		for _, current := range []bool{true, false} {
			if !current {
				entry.Server.Args[1] = "--stale"
				pin.Definition = entry.Server.Definition()
			}
			lock := lockfile.PackLock{MCPServers: []mcp.LockedServer{pin}}
			if err := lock.Save(project); err != nil {
				t.Fatal(err)
			}
			pinned, rustPinned := inspect(goHost), inspect(rust)
			changed := !reflect.DeepEqual(want.Artifacts, pinned.Artifacts)
			if changed != current || !reflect.DeepEqual(pinned.Artifacts, rustPinned.Artifacts) {
				t.Fatalf("MCP preflight differs with current pin=%t\nGo: %+v\nRust: %+v", current, pinned.Artifacts, rustPinned.Artifacts)
			}
		}
	})
	t.Run("ambient_preflight", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			t.Skip("requires Unix artifact planning")
		}
		setParityAgentpackHome(t, root, "ambient-preflight")
		project := filepath.Join(root, "ambient-workspace")
		if err := os.MkdirAll(filepath.Join(project, "fixture"), 0700); err != nil {
			t.Fatal(err)
		}
		copyParityFile(t, filepath.Join(fixture, "SKILL.md"), filepath.Join(project, "fixture", "SKILL.md"), 0644)
		if err := os.WriteFile(filepath.Join(project, "agentpack.toml"), []byte("name = 'ambient'\n[dependencies]\nfixture = { path = './fixture' }\n"), 0600); err != nil {
			t.Fatal(err)
		}
		fake := filepath.Join(project, "claude")
		if err := os.WriteFile(fake, []byte("#!/bin/sh\nexit 0\n"), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("CLAUDE_CODE_PATH", fake)
		if got := run(t, goHost, []string{"--workspace", project, "--no-progress", "lock"}); got.code != 0 {
			t.Fatalf("Go lock: %+v", got)
		}
		for _, name := range []string{"fixture", "standalone"} {
			dir := filepath.Join(os.Getenv("HOME"), ".claude", "skills", name)
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = os.RemoveAll(dir) })
			copyParityFile(t, filepath.Join(fixture, "SKILL.md"), filepath.Join(dir, "SKILL.md"), 0644)
		}
		for policy, status := range map[string]int{"local": 0, "ci": 3} {
			args := []string{"--workspace", project, "preflight", "--agent", "claude", "--policy", policy, "--json"}
			inspect := func(binary string) environment.Report {
				t.Helper()
				got := run(t, binary, args)
				var report environment.Report
				if err := json.Unmarshal([]byte(got.stdout), &report); err != nil || got.code != status {
					t.Fatalf("%s ambient %s: %+v (%v)", filepath.Base(binary), policy, got, err)
				}
				report.Artifacts = slices.DeleteFunc(report.Artifacts, func(item environment.ArtifactRecord) bool { return item.Kind != "skill" })
				report.Findings = slices.DeleteFunc(report.Findings, func(item environment.Finding) bool {
					return item.Code != "AMBIENT_ARTIFACT" && item.Code != "CONFIG_SHADOWED"
				})
				return report
			}
			want, got := inspect(goHost), inspect(rust)
			if len(want.Artifacts) != 3 || len(want.Findings) != 2 || !reflect.DeepEqual(got.Artifacts, want.Artifacts) || !reflect.DeepEqual(got.Findings, want.Findings) {
				t.Fatalf("ambient %s differs\nGo: %+v %+v\nRust: %+v %+v", policy, want.Artifacts, want.Findings, got.Artifacts, got.Findings)
			}
		}
	})
	t.Run("preflight_publication_pending", func(t *testing.T) {
		if runtime.GOOS != "linux" {
			t.Skip("Go serializes Linux default-mode publication")
		}
		setParityAgentpackHome(t, root, "preflight-publication-home")
		definition := t.TempDir()
		for name, content := range map[string]string{
			"agentpack.toml": "name = 'fixture'\n",
			"pack.lock":      "lockfile_version = 2\n",
		} {
			if err := os.WriteFile(filepath.Join(definition, name), []byte(content), 0600); err != nil {
				t.Fatal(err)
			}
		}
		state, err := paths.ProjectStateDir(definition)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.MkdirAll(state, 0700); err != nil {
			t.Fatal(err)
		}
		lock := filepath.Join(state, "mutation.lock")
		if file, err := os.OpenFile(lock, os.O_CREATE|os.O_RDWR, 0600); err != nil {
			t.Fatal(err)
		} else if err := file.Close(); err != nil {
			t.Fatal(err)
		}
		journal := filepath.Join(state, "staging-default.publish")
		const pending = "unfinished fixture"
		if err := os.WriteFile(journal, []byte(pending), 0600); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.Remove(journal) })
		args := []string{"--workspace", definition, "preflight", "--json"}
		for _, host := range []string{goHost, rust} {
			result := run(t, host, args)
			const message = "staging publication was interrupted; run agentpack sync to recover it"
			if result.code != 5 || !strings.Contains(result.stdout, message) {
				t.Fatalf("%s did not report pending publication: %+v", filepath.Base(host), result)
			}
			if data, err := os.ReadFile(journal); err != nil || string(data) != pending {
				t.Fatalf("%s changed the pending publication: %q, %v", filepath.Base(host), data, err)
			}
		}
	})
	t.Run("preflight_inputs", func(t *testing.T) {
		setParityAgentpackHome(t, root, "preflight-home")
		definition := filepath.Join(root, "preflight")
		if err := os.Mkdir(definition, 0700); err != nil {
			t.Fatal(err)
		}
		manifest := filepath.Join(definition, "agentpack.toml")
		const definitionText = "name = \"fixture\"\n"
		if err := os.WriteFile(manifest, []byte(definitionText), 0600); err != nil {
			t.Fatal(err)
		}
		roots := []string{"--definition-root", definition, "--workspace", definition}
		var initial []cliRecording
		for _, command := range [][]string{
			{"preflight", "--policy", "bogus", "--json"},
			{"preflight", "--target", "bogus", "--json"},
			{"preflight", "extra", "--json"},
			{"preflight", "--json"},
			{"probe"},
			{"probe", "--target", "cursor"},
			{"probe", "--agent", "claude", "extra"},
			{"probe", "--policy", "bogus", "--agent", "claude"},
			{"probe", "--agent", "claude", "--json"},
		} {
			args := append(slices.Clone(roots), command...)
			got, want := run(t, rust, args), run(t, goHost, args)
			initial = append(initial, observe(args, want))
			if want.stdout != "" {
				decode := func(payload string) any {
					var value any
					if err := json.Unmarshal([]byte(payload), &value); err != nil {
						t.Fatalf("%q: %v", payload, err)
					}
					return value
				}
				if !reflect.DeepEqual(decode(got.stdout), decode(want.stdout)) {
					t.Errorf("%q: Rust report %s; Go report %s", args, got.stdout, want.stdout)
				}
				got.stdout, want.stdout = "", ""
			}
			compare(t, args, got, want)
		}
		recordGoParity(t, "initial.json", initial)
		if data, err := os.ReadFile(manifest); err != nil || string(data) != definitionText {
			t.Fatalf("preflight changed manifest: %q, %v", data, err)
		}
		if _, err := os.Stat(filepath.Join(definition, "pack.lock")); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("preflight created lock: %v", err)
		}
		if result := run(t, goHost, append(slices.Clone(roots), "lock")); result.code != 0 {
			t.Fatalf("fixture lock: %+v", result)
		}

		for _, action := range []string{"preflight", "probe"} {
			args := append(slices.Clone(roots), action, "--agent", "claude", "--mode", "unknown")
			compare(t, args, run(t, rust, args), run(t, goHost, args))
		}
		fake := filepath.Join(definition, "fake-claude")
		marker := filepath.Join(definition, ".probe-executed")
		script := fmt.Sprintf("#!/bin/sh\ntouch %q\nexit 1\n", marker)
		if err := os.WriteFile(fake, []byte(script), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("CLAUDE_CODE_PATH", fake)
		t.Run("target_and_policy", func(t *testing.T) {
			for _, flags := range [][]string{
				{"--agent", "claude", "--target", "agy", "--policy", "controlled"},
				{"--target", "claude", "--policy", "inherit"},
			} {
				args := append(append(slices.Clone(roots), "preflight", "--json"), flags...)
				var expected environment.Report
				for _, host := range []string{goHost, rust} {
					result := run(t, host, args)
					var report environment.Report
					if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
						t.Fatalf("%s %v: %+v (%v)", filepath.Base(host), flags, result, err)
					}
					if result.code != 0 || !report.OK || report.OverallStatus != "ready_with_warnings" {
						t.Fatalf("%s did not accept the empty plan: %+v", filepath.Base(host), result)
					}
					if host == goHost {
						expected = report
					} else if report.Target != expected.Target || report.Policy != expected.Policy || report.PolicyDigest != expected.PolicyDigest || report.ExpectedTarget != expected.ExpectedTarget {
						t.Fatalf("%v: Go chose %q/%q, Rust chose %q/%q", flags, expected.Target, expected.Policy, report.Target, report.Policy)
					}
				}
			}
		})
		t.Run("inherited_configuration", func(t *testing.T) {
			path := filepath.Join(os.Getenv("HOME"), ".claude", "settings.json")
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte("{}\n"), 0600); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() {
				if err := os.Remove(path); err != nil {
					t.Error(err)
				}
			})
			args := append(slices.Clone(roots), "preflight", "--agent", "claude", "--policy", "ci", "--json")
			for _, host := range []string{goHost, rust} {
				result := run(t, host, args)
				var report environment.Report
				if err := json.Unmarshal([]byte(result.stdout), &report); err != nil || result.code != 3 || report.OK {
					t.Fatalf("%s inherited CI config: %+v (%v)", filepath.Base(host), result, err)
				}
				if !slices.ContainsFunc(report.Findings, func(f environment.Finding) bool {
					return f.Code == "INHERITED_CONFIG" && f.Source == path && f.Severity == "violation"
				}) {
					t.Fatalf("%s omitted the inherited configuration finding: %+v", filepath.Base(host), report.Findings)
				}
			}
		})
		args := append(slices.Clone(roots), "probe", "--agent", "claude", "--json")
		got, want := run(t, rust, args), run(t, goHost, args)
		stageFindings := func(stdout string) []json.RawMessage {
			var report struct {
				Findings []json.RawMessage
			}
			if err := json.Unmarshal([]byte(stdout), &report); err != nil {
				t.Fatalf("decode probe refusal: %v", err)
			}
			var stage []json.RawMessage
			for _, item := range report.Findings {
				var fields map[string]any
				if err := json.Unmarshal(item, &fields); err != nil {
					t.Fatal(err)
				}
				if code, ok := fields["code"].(string); ok && strings.HasPrefix(code, "STAGING_") {
					stable, err := json.Marshal(fields)
					if err != nil {
						t.Fatal(err)
					}
					stage = append(stage, stable)
				}
			}
			return stage
		}
		recordGoParity(t, "missing-staging.json", stageFindings(want.stdout))
		if left, right := stageFindings(got.stdout), stageFindings(want.stdout); len(right) != 2 || !reflect.DeepEqual(left, right) {
			t.Errorf("staging findings differ: Rust %s; Go %s", left, right)
		}
		got.stdout, want.stdout = "", ""
		compare(t, args, got, want)
		if _, err := os.Stat(marker); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("probe executed native CLI without staging: %v", err)
		}
		contractPath := filepath.Join(definition, "requirements.json")
		contract := `{
  "schema_version": 1, "unknown_required": "allow",
  "requirements": [
    {"id":"prevent-write","selector":{"category":"planned_write"},"predicate":"no_workspace_write"},
    {"id":"specific-allowance","selector":{"category":"planned_write"},"predicate":"no_workspace_write"},
    {"id":"claude-only","target":"claude","selector":{"category":"planned_write"},"predicate":"no_workspace_write"},
    {"id":"skill-observed","selector":{"category":"skill"},"predicate":"present","minimum_evidence":"observed"},
    {"id":"skill-absent","selector":{"category":"skill","name":"missing"},"predicate":"absent"},
    {"id":"skill-present","selector":{"category":"skill","name":"required"},"predicate":"present"}
  ],
  "allowances": [{"requirement_id":"specific-allowance","rationale":"workspace overlay is approved for the fixture"}]
}`
		recordGoParity(t, "requirements.json", []string{contract})
		if err := os.WriteFile(contractPath, []byte(contract), 0600); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGY_PATH", fake)
		command := append(slices.Clone(roots), "preflight", "--target", "agy", "--contract", contractPath, "--json")
		results := func(host string) []map[string]string {
			t.Helper()
			actual := run(t, host, command)
			var report struct {
				ContractResults []map[string]string `json:"contract_results"`
			}
			if err := json.Unmarshal([]byte(actual.stdout), &report); err != nil {
				t.Fatalf("decode contract results: %v: %+v", err, actual)
			}
			return report.ContractResults
		}
		left, right := results(rust), results(goHost)
		if goParityFixtureDir(t) != "" {
			data, err := json.Marshal(right)
			if err != nil {
				t.Fatal(err)
			}
			recordGoParity(t, "contract-results.json", json.RawMessage(strings.ReplaceAll(string(data), root, "$ROOT")))
		}
		if len(right) != 6 || right[4]["result"] != "satisfied" || right[5]["result"] != "violated" || !reflect.DeepEqual(left, right) {
			t.Fatalf("Rust contract results %v; Go %v", left, right)
		}
		invalid := strings.Replace(contract, `"id":"specific-allowance"`, `"id":"prevent-write"`, 1)
		if err := os.WriteFile(contractPath, []byte(invalid), 0600); err != nil {
			t.Fatal(err)
		}
		for _, candidate := range []string{goHost, rust} {
			actual := run(t, candidate, command)
			if actual.code != 2 || !strings.Contains(actual.stdout+actual.stderr, "duplicate requirement id") {
				t.Fatalf("invalid contract was accepted: %+v", actual)
			}
		}
		if _, err := os.Stat(marker); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("contract evaluation started a native CLI: %v", err)
		}
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
			return
		}
		t.Run("inheritance_and_secret_names", func(t *testing.T) {
			if claudeLibrary == "" {
				t.Skip("requires pinned Claude staging library")
			}
			project := t.TempDir()
			write := func(path, contents string) {
				t.Helper()
				if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(path, []byte(contents), 0600); err != nil {
					t.Fatal(err)
				}
			}
			const syntheticValue = "test-only-environment-value"
			const syntheticConfig = "test-only-inherited-setting"
			home := filepath.Join(root, "preflight-inheritance-home")
			t.Setenv("HOME", home)
			t.Setenv("FIXTURE_GATEWAY_TOKEN", "")
			t.Setenv("FIXTURE_GATEWAY_PASSWORD", syntheticValue)
			write(filepath.Join(home, ".claude.json"), "")
			write(filepath.Join(home, ".claude", "settings.json"), fmt.Sprintf(`{"fixture":%q}`, syntheticConfig))
			write(filepath.Join(project, "agentpack.toml"), `
name = 'fixture'
[mcp.servers.fixture]
command = 'tool-fixture'
[mcp.servers.fixture.env]
FIXTURE_GATEWAY_TOKEN = 'fixture-missing-value'
FIXTURE_GATEWAY_PASSWORD = 'fixture-configured-value'
FIXTURE_TRACE = ''
`)
			write(filepath.Join(project, "pack.lock"), `lockfile_version = 2
`)
			inspect := func(host, policy string) ([]string, []environment.Finding) {
				result := run(t, host, []string{"--definition-root", project, "--workspace", project,
					"preflight", "--target", "claude", "--policy", policy, "--json"})
				var report environment.Report
				if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
					t.Fatalf("decode preflight: %+v (%v)", result, err)
				}
				wantStatus, wantCode := "ready_with_warnings", 0
				if policy == "ci" {
					wantStatus, wantCode = "violated", 3
				}
				if report.OverallStatus != wantStatus || result.code != wantCode || report.OK != (wantCode == 0) {
					t.Errorf("%s %s preflight status %s, ok=%t, exit %d; want %s, exit %d", filepath.Base(host), policy, report.OverallStatus, report.OK, result.code, wantStatus, wantCode)
				}
				for _, forbidden := range []string{syntheticValue, syntheticConfig, "fixture-missing-value", "fixture-configured-value"} {
					if strings.Contains(result.stdout+result.stderr, forbidden) {
						t.Fatal("preflight exposed a fixture setting or secret value")
					}
				}
				var findings []environment.Finding
				for _, finding := range report.Findings {
					if finding.Code == "INHERITED_CONFIG" || finding.Code == "SECRET_NAME_MISSING" {
						findings = append(findings, finding)
					}
				}
				return report.Inheritance, findings
			}
			for _, policy := range []string{"local", "ci"} {
				gotNotes, got := inspect(rust, policy)
				wantNotes, want := inspect(goHost, policy)
				if len(want) != 2 || !reflect.DeepEqual(gotNotes, wantNotes) || !reflect.DeepEqual(got, want) {
					t.Errorf("%s inheritance: Rust %v %+v; Go %v %+v", policy, gotNotes, got, wantNotes, want)
				}
			}
		})
		t.Setenv("AGENTPACK_SESSION_WORKER", "")
		t.Setenv("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY", "")
		socketDir, err := os.MkdirTemp("", "ap-cli-ts-")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.RemoveAll(socketDir) })
		socket := filepath.Join(socketDir, "spy.sock")
		listener, err := net.ListenUnix("unix", &net.UnixAddr{Name: socket, Net: "unix"})
		if err != nil {
			t.Fatal(err)
		}
		t.Setenv("TS_SOCKET", socket)
		networkDir := filepath.Join(os.Getenv("AGENTPACK_HOME"), "network")
		t.Cleanup(func() {
			defer listener.Close()
			if err := listener.SetDeadline(time.Now().Add(10 * time.Millisecond)); err != nil {
				t.Error(err)
			} else if conn, err := listener.Accept(); err == nil {
				_ = conn.Close()
				t.Error("CLI fixture connected to Tailscale LocalAPI")
			} else if !errors.Is(err, os.ErrDeadlineExceeded) {
				t.Errorf("check LocalAPI listener: %v", err)
			}
			for _, name := range []string{"gateway.log", "node.json", "workers.log", "sessions"} {
				if _, err := os.Lstat(filepath.Join(networkDir, name)); !errors.Is(err, os.ErrNotExist) {
					t.Errorf("CLI fixture started a gateway or worker (%s): %v", name, err)
				}
			}
		})
		args = append(slices.Clone(roots), "claude")
		if actual := run(t, goHost, args); actual.code != 1 {
			t.Fatalf("Go launch did not return the fake Claude exit: %+v", actual)
		}
		if err := os.Remove(marker); err != nil {
			t.Fatalf("Go launch did not publish the targeted fixture: %v", err)
		}
		args = append(slices.Clone(roots), "preflight", "--target", "claude", "--json")
		t.Run("receipt_freshness", func(t *testing.T) {
			contract := environment.Contract{SchemaVersion: 1, Requirements: []environment.Requirement{
				{ID: "catalog", Selector: map[string]any{"category": "plugin", "scope": "controlled_projection"}, Predicate: "coverage_complete"},
				{ID: "fixture", Selector: map[string]any{"category": "plugin", "scope": "controlled_projection", "name": "plugin:fixture"}, Predicate: "present", MinimumEvidence: "observed"},
				{ID: "absent", Selector: map[string]any{"category": "plugin", "scope": "controlled_projection", "name": "missing"}, Predicate: "absent", MinimumEvidence: "observed"},
				{ID: "unknown", Selector: map[string]any{"category": "plugin", "scope": "workspace_session", "name": "missing"}, Predicate: "absent", MinimumEvidence: "observed"},
			}}
			data, err := json.Marshal(contract)
			if err != nil {
				t.Fatal(err)
			}
			path := filepath.Join(t.TempDir(), "contract.json")
			recordGoParity(t, "contract.json", []string{string(data)})
			if err := os.WriteFile(path, data, 0600); err != nil {
				t.Fatal(err)
			}
			args := append(slices.Clone(args), "--contract", path)
			var goReport environment.Report
			goPreflight := run(t, goHost, args)
			if err := json.Unmarshal([]byte(goPreflight.stdout), &goReport); err != nil {
				t.Fatal(err)
			}
			for _, host := range []string{goHost, rust} {
				missing := run(t, host, append(slices.Clone(args), "--receipt", "latest"))
				if !strings.Contains(missing.stdout, "RECEIPT_MISSING") {
					t.Fatalf("%s did not report the missing receipt: %+v", filepath.Base(host), missing)
				}
			}
			evidencePath := filepath.Join(t.TempDir(), "catalog.json")
			evidence := []byte("{\"present\":true}\n")
			if err := os.WriteFile(evidencePath, evidence, 0600); err != nil {
				t.Fatal(err)
			}
			receipt := environment.Receipt{
				SchemaVersion: 1, Phase: "probe", ReceiptID: "fixture-receipt", CreatedAt: time.Now().UTC(),
				SourceIdentity: goReport.SourceIdentity, LockDigest: goReport.LockDigest, Mode: goReport.Mode,
				WorkspaceDigest: goReport.WorkspaceDigest, GenerationID: goReport.GenerationID, PolicyDigest: goReport.PolicyDigest,
				Target: goReport.ExpectedTarget, OverallStatus: "ready", Termination: environment.Termination{Status: "completed"},
				Coverage: []environment.CoverageNote{{Category: "plugin", Scope: "controlled_projection", Completeness: "complete"}},
			}
			for property, artifact := range map[string]string{"presence": "plugin:fixture", "catalog_complete": ""} {
				receipt.Properties = append(receipt.Properties, environment.ObservedProperty{
					Category: "plugin", Scope: "controlled_projection", ArtifactID: artifact, Property: property, Value: true,
					Evidence: environment.EvidenceObserved, EvidenceRef: evidencePath, Method: "fixture catalog",
					EvidenceDigest: fmt.Sprintf("sha256:%x", sha256.Sum256(evidence)),
				})
			}
			if goParityFixtureDir(t) != "" {
				// References are restored to the replay's isolated evidence file.
				data, err := json.Marshal(receipt)
				if err != nil {
					t.Fatal(err)
				}
				recordGoParity(t, "receipt.json", []string{strings.ReplaceAll(string(data), evidencePath, "$EVIDENCE")})
			}
			if _, err := environment.SaveReceipt(definition, receipt); err != nil {
				t.Fatal(err)
			}
			check := func(want string, extra ...string) {
				t.Helper()
				command := append(append(slices.Clone(args), "--receipt", "latest"), extra...)
				var goReport environment.Report
				var goCode int
				observationFindings := func(report environment.Report) string {
					selected := slices.DeleteFunc(slices.Clone(report.Findings), func(f environment.Finding) bool {
						return f.Code != "RECEIPT_STALE" && f.Code != "OBSERVATION_UNAVAILABLE"
					})
					data, err := json.Marshal(selected)
					if err != nil {
						t.Fatal(err)
					}
					return string(data)
				}
				for _, host := range []string{goHost, rust} {
					var report environment.Report
					result := run(t, host, command)
					if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
						t.Fatal(err)
					}
					if host == goHost {
						goReport, goCode = report, result.code
					} else if report.OverallStatus != goReport.OverallStatus || result.code != goCode || report.OK != goReport.OK {
						t.Fatalf("%s receipt preflight status %s, ok=%t, exit %d; Go %s, ok=%t, exit %d", want, report.OverallStatus, report.OK, result.code, goReport.OverallStatus, goReport.OK, goCode)
					}
					if got, want := observationFindings(report), observationFindings(goReport); got != want {
						t.Fatalf("observation findings differ: Rust %s; Go %s", got, want)
					}
					if !slices.ContainsFunc(report.Findings, func(f environment.Finding) bool {
						return f.Code == want && (want != "OBSERVATION_UNAVAILABLE" || f.Severity == environment.SeverityError)
					}) || (want == "NATIVE_OBSERVED") != (len(report.Properties) == len(receipt.Properties)) {
						t.Fatalf("%s wanted %s with Go receipt %+v, got %+v", filepath.Base(host), want, receipt.Target, report.Findings)
					}
					expected := []string{"unknown", "unknown", "unknown", "unknown"}
					if want == "NATIVE_OBSERVED" {
						expected = []string{"satisfied", "satisfied", "satisfied", "unknown"}
					}
					var outcomes []string
					for _, outcome := range report.ContractResults {
						outcomes = append(outcomes, outcome.Result)
					}
					if !slices.Equal(outcomes, expected) {
						t.Fatalf("%s contract results %v, want %v", filepath.Base(host), outcomes, expected)
					}
				}
			}
			check("NATIVE_OBSERVED")
			check("RECEIPT_STALE", "--policy", "ci")
			if err := os.WriteFile(evidencePath, []byte("edited evidence\n"), 0600); err != nil {
				t.Fatal(err)
			}
			check("OBSERVATION_UNAVAILABLE")
		})
		t.Run("native_probe", func(t *testing.T) {
			fake := filepath.Join(t.TempDir(), "claude")
			const script = "#!/bin/sh\n" +
				"if [ \"$1\" = --version ]; then printf '%s\\n' '2.1.296 (Claude Code)'; exit; fi\n" +
				"case \"$HOME\" in */probe-diagnostics/*) ;; *) exit 127 ;; esac\n" +
				"[ -z \"$ANTHROPIC_API_KEY\" ] || exit 127\n" +
				"case \"$*\" in\n" +
				"  *'plugin list --json') printf '%s\\n' '[{\"id\":\"agentpack-bundle@fixture\",\"enabled\":true}]' ;;\n" +
				"  *'plugin details agentpack-bundle@fixture') printf '%s\\n' 'Skills (1) fixture' ;;\n" +
				"  '-p '*'--strict-mcp-config --settings '*disableAllHooks*) printf '%s\\n' '{\"type\":\"system\",\"subtype\":\"init\",\"skills\":[\"agentpack-bundle:fixture\"],\"apiKeySource\":\"none\"}'; exit 1 ;;\n" +
				"  *) exit 127 ;;\nesac\n"
			recordGoParity(t, "adapter.json", []string{script})
			if err := os.WriteFile(fake, []byte(script), 0700); err != nil {
				t.Fatal(err)
			}
			t.Setenv("CLAUDE_CODE_PATH", fake)
			t.Setenv("ANTHROPIC_API_KEY", "fixture-only")
			var expected environment.Receipt
			for _, host := range []string{goHost, rust} {
				command := append(slices.Clone(roots), "probe", "--agent", "claude", "--json")
				result := run(t, host, command)
				var receipt environment.Receipt
				if err := json.Unmarshal([]byte(result.stdout), &receipt); err != nil || result.code != 0 {
					t.Fatalf("%s native probe: %+v (%v)", filepath.Base(host), result, err)
				}
				if receipt.Effects.ModelCalls || len(receipt.DiagnosticRefs) != 4 {
					t.Fatalf("%s observed without the expected isolation: %+v", filepath.Base(host), receipt)
				}
				stored, err := environment.LoadReceipt(definition, receipt.ReceiptID)
				if err != nil || !reflect.DeepEqual(stored, receipt) {
					t.Fatalf("%s stored receipt differs: %+v (%v)", filepath.Base(host), stored, err)
				}
				for _, consumer := range []string{goHost, rust} {
					result := run(t, consumer, append(slices.Clone(args), "--receipt", receipt.ReceiptID))
					if !strings.Contains(result.stdout, "NATIVE_OBSERVED") || strings.Contains(result.stdout, "RECEIPT_STALE") {
						t.Fatalf("%s did not trust %s's fresh receipt: %+v", filepath.Base(consumer), filepath.Base(host), result)
					}
				}
				receipt.DiagnosticRefs = nil
				receipt.ReceiptID = ""
				receipt.CreatedAt = time.Time{}
				for i := range receipt.Properties {
					receipt.Properties[i].EvidenceRef = ""
					receipt.Properties[i].EvidenceDigest = ""
				}
				if host == goHost {
					expected = receipt
					recordGoParity(t, "receipt.json", []environment.Receipt{receipt})
				} else if !reflect.DeepEqual(receipt, expected) {
					t.Fatalf("Rust receipt %+v; Go receipt %+v", receipt, expected)
				}
			}
		})
		for _, stale := range []bool{false, true} {
			if stale {
				if err := os.WriteFile(filepath.Join(definition, "CLAUDE.md"), []byte("updated instructions\n"), 0600); err != nil {
					t.Fatal(err)
				}
			}
			got, want := run(t, rust, args), run(t, goHost, args)
			left, right := stageFindings(got.stdout), stageFindings(want.stdout)
			if !reflect.DeepEqual(left, right) || len(right) != 0 && !stale || stale && (len(right) != 1 || !bytes.Contains(right[0], []byte("STAGING_INPUTS_STALE"))) {
				t.Fatalf("preflight stale=%t: Rust findings %s; Go findings %s", stale, left, right)
			}
			var rustReport, goReport environment.Report
			if err := json.Unmarshal([]byte(got.stdout), &rustReport); err != nil {
				t.Fatal(err)
			}
			if err := json.Unmarshal([]byte(want.stdout), &goReport); err != nil {
				t.Fatal(err)
			}
			if got.code != want.code || rustReport.OverallStatus != goReport.OverallStatus || rustReport.OK != goReport.OK {
				t.Fatalf("preflight stale=%t: Rust status %s, ok=%t, exit %d; Go %s, ok=%t, exit %d", stale, rustReport.OverallStatus, rustReport.OK, got.code, goReport.OverallStatus, goReport.OK, want.code)
			}
		}
		args = append(slices.Clone(roots), "probe", "--agent", "claude", "--json")
		got = run(t, rust, args)
		if got.code != 5 || !strings.Contains(got.stderr, "STAGING_INPUTS_STALE") {
			t.Fatalf("Rust probe accepted stale inputs: %+v", got)
		}
		if _, err := os.Stat(marker); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("preflight or stale probe executed native CLI: %v", err)
		}
	})

	t.Run("claude_native_cases", func(t *testing.T) {
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" || claudeLibrary == "" {
			t.Skip("requires Unix staging and a pinned Claude library")
		}
		setParityAgentpackHome(t, root, "claude-probe-home")
		staging := filepath.Join(root, "claude-probe-staging")
		if err := os.Mkdir(staging, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGENTPACK_STAGING_ROOT", staging)
		folder, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		write := func(path, contents string, mode os.FileMode) {
			t.Helper()
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte(contents), mode); err != nil {
				t.Fatal(err)
			}
		}
		source := t.TempDir()
		for name, contents := range map[string]string{
			".claude-plugin/plugin.json": "{\"name\":\"probe-fixture\",\"version\":\"1.0.0\"}",
			"skills/alpha/SKILL.md":      "---\nname: alpha\ndescription: Tests a dropped skill\n---\nBody\n",
			"skills/zeta/SKILL.md":       "---\nname: zeta\ndescription: Tests an ambient winner\n---\nBody\n",
			"commands/ship.md":           "---\ndescription: Tests command discovery\n---\nBody\n",
			"agents/helper.md":           "---\nname: helper\ndescription: Tests agent discovery\n---\nBody\n",
		} {
			write(filepath.Join(source, name), contents, 0600)
		}
		key, commit, cached, digest, err := cache.CopyPackageDirToCache(source, "fixture:claude-probe")
		if err != nil {
			t.Fatal(err)
		}
		pack := lockfile.EmptyForProject(folder)
		pack.Packages = []lockfile.Package{{Module: "local/probe-fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "probe-fixture", URL: "file:///fixture/claude", Commit: commit, CacheKey: key, ContentHash: digest}}
		if err := pack.Save(folder); err != nil {
			t.Fatal(err)
		}
		write(filepath.Join(folder, "agentpack.toml"), "name = 'claude-probe'\n[dependencies]\n", 0600)
		fake := filepath.Join(folder, "claude")
		write(fake, "#!/bin/sh\n: > launched\nexit 1\n", 0700)
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "workspace.json", captureStagingReplayTree(t, folder, "native-probe", strings.NewReplacer()))
			recordGoParity(t, "cache.json", captureStagingReplayTree(t, cached, "cache/"+key, strings.NewReplacer()))
		}
		t.Setenv("CLAUDE_CODE_PATH", fake)
		t.Setenv("ANTHROPIC_API_KEY", "fixture-only")
		roots := []string{"--workspace", folder, "--definition-root", folder, "--no-progress"}
		if result := run(t, goHost, append(slices.Clone(roots), "claude")); result.code != 1 {
			t.Fatalf("Go launch did not stage the fixture: %+v", result)
		}
		const catalog = "[{\"id\":\"unrelated\"},{\"id\":\"agentpack-bundle@fixture\",\"enabled\":null}]"
		const session = "{\"type\":\"system\",\"subtype\":\"init\",\"skills\":[\"zeta\",\"agentpack-bundle:zeta\"],\"slash_commands\":[\"agentpack-bundle:ship\"],\"agents\":[\"agentpack-bundle:helper\"],\"apiKeySource\":\"none\"}"
		for _, tc := range []struct {
			name, version, list, details, init       string
			versionExit, detailsExit, exit, evidence int
		}{
			{"version_failed", "", "", "", "", 9, 0, 5, 1},
			{"version_malformed", "Claude Code dev build", "", "", "", 0, 0, 5, 1},
			{"version_unvalidated", "2.2.0 (Claude Code)", "", "", "", 0, 0, 4, 1},
			{"catalog_invalid", "2.1.296", "[{\"id\":\"agentpack-bundle\"},{\"id\":\"agentpack-bundle\"}]", "", "", 0, 0, 4, 2},
			{"catalog_absent", "2.1.296", "[]", "", session, 0, 0, 0, 3},
			{"details_failed", "2.1.296", catalog, "", "", 0, 17, 4, 3},
			{"details_legacy", "2.1.295", catalog, "Skills (0)\nAgents (1) helper", "", 0, 0, 0, 3},
			{"details_invalid_legacy", "2.1.295", catalog, "Skills (3) zeta, zeta", "", 0, 0, 4, 3},
			{"session_fallback", "2.1.296", catalog, "Skills (2) zeta, zeta", strings.Replace(session, "\"apiKeySource\":\"none\"", "\"apiKeySource\":\"fixture-token\"", 1), 0, 0, 0, 4},
			{"session_order", "2.1.296", catalog, "Skills (1) zeta", session, 0, 0, 0, 4},
			{"session_missing_categories", "2.1.296", catalog, "Skills (1) zeta", "{\"type\":\"system\",\"subtype\":\"init\",\"skills\":[]}", 0, 0, 0, 4},
			{"session_malformed", "2.1.296", catalog, "Skills (1) zeta", strings.Replace(session, "\"apiKeySource\":\"none\"", "\"apiKeySource\":true", 1), 0, 0, 0, 4},
			{"session_duplicate", "2.1.296", catalog, "Skills (1) zeta", strings.Replace(session, "\"zeta\",\"agentpack-bundle:zeta\"", "\"zeta\",\"zeta\"", 1), 0, 0, 0, 4},
		} {
			t.Run(tc.name, func(t *testing.T) {
				script := fmt.Sprintf("#!/bin/sh\n"+
					"if [ \"$1\" = --version ]; then printf '%%s\\n' '%s'; exit %d; fi\n"+
					"case \"$HOME\" in */probe-diagnostics/*) ;; *) exit 127 ;; esac\n"+
					"[ -z \"$ANTHROPIC_API_KEY\" ] || exit 127\n"+
					"case \"$*\" in\n"+
					"  *'plugin list --json') printf '%%s\\n' '%s' ;;\n"+
					"  *'plugin details agentpack-bundle@fixture') printf '%%s\\n' '%s'; exit %d ;;\n"+
					"  '-p '*'--strict-mcp-config --settings '*disableAllHooks*) printf '%%s\\n' '%s'; exit 1 ;;\n"+
					"  *) exit 127 ;;\nesac\n", tc.version, tc.versionExit, tc.list, tc.details, tc.detailsExit, tc.init)
				write(fake, script, 0700)
				command := append(slices.Clone(roots), "probe", "--agent", "claude", "--json")
				observe := func(host string) environment.Receipt {
					t.Helper()
					actual := run(t, host, command)
					var receipt environment.Receipt
					if err := json.Unmarshal([]byte(actual.stdout), &receipt); err != nil || actual.code != tc.exit || len(receipt.DiagnosticRefs) != tc.evidence {
						t.Fatalf("%s probe exit %d, want %d with %d diagnostic refs: %+v (%v)", filepath.Base(host), actual.code, tc.exit, tc.evidence, actual, err)
					}
					stored, err := environment.LoadReceipt(folder, receipt.ReceiptID)
					if err != nil || !reflect.DeepEqual(stored, receipt) {
						t.Fatalf("%s stored receipt differs: %+v (%v)", filepath.Base(host), stored, err)
					}
					for i, path := range receipt.DiagnosticRefs {
						receipt.DiagnosticRefs[i] = filepath.Base(path)
					}
					receipt.ReceiptID = ""
					receipt.CreatedAt = time.Time{}
					for i := range receipt.Properties {
						receipt.Properties[i].EvidenceRef = ""
						receipt.Properties[i].EvidenceDigest = ""
					}
					return receipt
				}
				want := observe(goHost)
				recordGoParity(t, "adapter.json", []string{script})
				recorded := want
				recorded.WorkspaceDigest, recorded.GenerationID = "$WORKSPACE_DIGEST", "$GENERATION_ID"
				recordGoParity(t, "probe.json", []any{tc.exit, recorded})
				if got := observe(rust); !reflect.DeepEqual(got, want) {
					t.Fatalf("Rust receipt %+v; Go receipt %+v", got, want)
				}
			})
		}
	})

	t.Run("opencode_native_inputs", func(t *testing.T) {
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
			t.Skip("requires Unix staging")
		}
		folder, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		write := func(name, contents string, permissions os.FileMode) {
			t.Helper()
			if err := os.WriteFile(filepath.Join(folder, name), []byte(contents), permissions); err != nil {
				t.Fatal(err)
			}
		}
		write("agentpack.toml", "name = 'opencode-inputs'\n[dependencies]\n", 0644)
		setParityAgentpackHome(t, root, "opencode-inputs-home")
		source := t.TempDir()
		if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: Fixture\ndescription: Tests native catalog\n---\nBody\n"), 0644); err != nil {
			t.Fatal(err)
		}
		key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:opencode-probe")
		if err != nil {
			t.Fatal(err)
		}
		pack := lockfile.EmptyForProject(folder)
		pack.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
		data, err := pack.SaveBytes(folder)
		if err != nil {
			t.Fatal(err)
		}
		write("pack.lock", string(data), 0644)
		const script = "#!/bin/sh\n" +
			"if [ \"$1\" = --version ]; then echo 1.17.11; exit 0; fi\n" +
			"case \"$HOME\" in */probe-diagnostics/*) ;; *) exit 1 ;; esac\n" +
			"[ \"$*\" = 'debug skill --pure' ] || exit 127\n" +
			"if [ -e .probe-invalid ]; then echo '[{\"name\":\"fixture\"}]'; exit; fi\n" +
			"[ -f \"$OPENCODE_CONFIG_DIR/skills/fixture/SKILL.md\" ] || exit 127\n" +
			"printf '[{\"name\":\"fixture\",\"location\":\"%s/skills/fixture/SKILL.md\"}]\\n' \"$OPENCODE_CONFIG_DIR\"\n"
		write("opencode", script, 0700)
		write("opencode.jsonc", "{\n // native input substitutions\n \"mcp\": {}, \"instructions\": [\"{env:AGENTPACK_FIXTURE_INSTRUCTIONS}\", \"{file:./reference.md}\"],\n}\n", 0644)
		write("reference.md", "first reference\n", 0644)
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "workspace.json", captureStagingReplayTree(t, folder, "native-probe", strings.NewReplacer(cache.FileURL(source), "file://$ROOT/source")))
			recordGoParity(t, "cache.json", captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), "cache", key), "cache/"+key, strings.NewReplacer()))
		}
		t.Setenv("OPENCODE_PATH", filepath.Join(folder, "opencode"))
		t.Setenv("OPENCODE_CONFIG", filepath.Join(folder, "opencode.jsonc"))
		t.Setenv("AGENTPACK_FIXTURE_INSTRUCTIONS", "fixture.md")
		t.Setenv("AGENTPACK_SESSION_WORKER", "1")
		staging := filepath.Join(root, "opencode-inputs-staging")
		if err := os.Mkdir(staging, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGENTPACK_STAGING_ROOT", staging)
		args := []string{"--workspace", folder, "--no-progress"}
		if result := run(t, goHost, append(slices.Clone(args), "opencode")); result.code != 1 {
			t.Fatalf("Go launch did not return the fake CLI exit: %+v", result)
		}
		check := func(stale bool) {
			t.Helper()
			for _, inspector := range []string{goHost, rust} {
				result := run(t, inspector, append(slices.Clone(args), "preflight", "--target", "opencode", "--json"))
				var report struct{ Findings []struct{ Code string } }
				if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
					t.Fatalf("decode OpenCode preflight: %+v, %v", result, err)
				}
				var codes []string
				for _, finding := range report.Findings {
					if strings.HasPrefix(finding.Code, "STAGING_") {
						codes = append(codes, finding.Code)
					}
				}
				if stale && (result.code != 3 || !slices.Equal(codes, []string{"STAGING_INPUTS_STALE"})) || !stale && len(codes) != 0 {
					t.Fatalf("%s stale=%t: %v", filepath.Base(inspector), stale, codes)
				}
			}
		}
		check(false)
		t.Run("native_probe", func(t *testing.T) {
			for _, host := range []string{goHost, rust} {
				command := append(slices.Clone(args), "probe", "--target", "opencode", "--json")
				result := run(t, host, command)
				var receipt environment.Receipt
				if err := json.Unmarshal([]byte(result.stdout), &receipt); err != nil || result.code != 0 {
					t.Fatalf("%s OpenCode probe: %+v (%v)", filepath.Base(host), result, err)
				}
				if len(receipt.Properties) != 3 || !slices.ContainsFunc(receipt.Properties, func(property environment.ObservedProperty) bool {
					return property.ArtifactID == "skills/fixture" && property.Property == "winner" && property.Value == "package"
				}) {
					t.Fatalf("%s selected the wrong OpenCode skill: %+v", filepath.Base(host), receipt.Properties)
				}
				if host == goHost {
					recordGoParity(t, "properties.json", nativeProbeProperties(receipt.Properties))
				}
				if _, err := environment.LoadReceipt(folder, receipt.ReceiptID); err != nil {
					t.Fatalf("%s wrote an unreadable receipt: %v", filepath.Base(host), err)
				}
			}
		})
		t.Run("incomplete_native_catalog", func(t *testing.T) {
			write(".probe-invalid", "", 0600)
			command := append(slices.Clone(args), "probe", "--agent", "opencode", "--json")
			var expected []environment.Finding
			for _, host := range []string{goHost, rust} {
				result := run(t, host, command)
				var receipt environment.Receipt
				if err := json.Unmarshal([]byte(result.stdout), &receipt); err != nil || result.code != 4 {
					t.Fatalf("%s accepted an incomplete catalog: %+v (%v)", filepath.Base(host), result, err)
				}
				if host == goHost {
					expected = receipt.Findings
				} else if !reflect.DeepEqual(expected, receipt.Findings) {
					t.Fatalf("OpenCode catalog findings differ\nGo: %+v\nRust: %+v", expected, receipt.Findings)
				}
			}
		})
		write("reference.md", "second reference\n", 0644)
		check(true)
		write("reference.md", "first reference\n", 0644)
		t.Setenv("AGENTPACK_FIXTURE_INSTRUCTIONS", "changed.md")
		check(true)
	})
	t.Run("codex_native_probe", func(t *testing.T) {
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
			t.Skip("requires Unix staging")
		}
		folder, err := filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		setParityAgentpackHome(t, root, "codex-probe-home")
		staging := filepath.Join(root, "codex-probe-staging")
		if err := os.Mkdir(staging, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGENTPACK_STAGING_ROOT", staging)
		t.Setenv("AGENTPACK_SESSION_WORKER", "1")
		homes, err := codex.ProjectHomes(folder)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = os.RemoveAll(homes) })
		source := t.TempDir()
		if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: Fixture\ndescription: Tests Codex prompt catalog\n---\nBody\n"), 0644); err != nil {
			t.Fatal(err)
		}
		key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:codex-probe")
		if err != nil {
			t.Fatal(err)
		}
		pack := lockfile.EmptyForProject(folder)
		pack.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
		if err := pack.Save(folder); err != nil {
			t.Fatal(err)
		}
		const message = "[{\"type\":\"message\",\"role\":\"developer\",\"content\":[{\"type\":\"input_text\",\"text\":\"<skills_instructions>\\\\n- \x60r0\x60 = \x60%s/skills\x60\\\\n### Available skills\\\\n- fixture: Fixture (file: r0/fixture/SKILL.md)\\\\n- inspect: Inspect (file: r0/inspect/SKILL.md)\\\\n- review: Review (file: r0/review/SKILL.md)\\\\n</skills_instructions>\"}]}]"
		const script = "#!/bin/sh\n" +
			"if [ \"$1\" = --version ]; then echo 'codex-cli 0.159.2'; exit; fi\n" +
			"case \"$HOME\" in */probe-diagnostics/*) ;; *) exit 1 ;; esac\n" +
			"case \"$*\" in *'debug prompt-input') ;; *) exit 127 ;; esac\n" +
			"[ -f \"$CODEX_HOME/skills/fixture/SKILL.md\" ] || exit 127\n" +
			"[ -f \"$CODEX_HOME/skills/inspect/SKILL.md\" ] && [ -f \"$CODEX_HOME/skills/review/SKILL.md\" ] || exit 127\n" +
			"[ ! -e \"$CODEX_HOME/auth.json\" ] || exit 127\n" +
			"printf '" + message + "\\n' \"$CODEX_HOME\"\n"
		for name, data := range map[string]string{
			"agentpack.toml":              "name = 'codex-probe'\n[dependencies]\n",
			"contract.json":               `{"schema_version":1,"requirements":[{"id":"unexpected","selector":{"category":"skill","name":"fixture"},"predicate":"absent"}]}`,
			".agents/commands/inspect.md": "Inspect the fixture.\n",
			".agents/agents/review.md":    "Review the fixture.\n",
			"codex":                       script,
		} {
			if err := os.MkdirAll(filepath.Dir(filepath.Join(folder, name)), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(folder, name), []byte(data), 0700); err != nil {
				t.Fatal(err)
			}
		}
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "workspace.json", captureStagingReplayTree(t, folder, "native-probe", strings.NewReplacer(cache.FileURL(source), "file://$ROOT/source")))
			recordGoParity(t, "cache.json", captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), "cache", key), "cache/"+key, strings.NewReplacer()))
		}
		t.Setenv("CODEX_PATH", filepath.Join(folder, "codex"))
		args := []string{"--workspace", folder, "--no-progress"}
		if result := run(t, goHost, append(slices.Clone(args), "codex")); result.code != 1 {
			t.Fatalf("Go launch did not return the fake CLI exit: %+v", result)
		}
		var expected environment.Receipt
		for _, host := range []string{goHost, rust} {
			command := append(slices.Clone(args), "probe", "--target", "codex", "--policy", "inherit", "--json")
			result := run(t, host, command)
			var receipt environment.Receipt
			if err := json.Unmarshal([]byte(result.stdout), &receipt); err != nil || result.code != 0 {
				t.Fatalf("%s Codex probe: %+v (%v)", filepath.Base(host), result, err)
			}
			if len(receipt.Properties) != 14 || !slices.ContainsFunc(receipt.Properties, func(property environment.ObservedProperty) bool {
				return property.ArtifactID == "skills/fixture" && property.Property == "winner" && property.Value == "package"
			}) {
				t.Fatalf("%s selected the wrong Codex skill: %+v", filepath.Base(host), receipt.Properties)
			}
			for category, name := range map[string]string{"command": "inspect", "agent": "review"} {
				if !slices.ContainsFunc(receipt.Properties, func(property environment.ObservedProperty) bool {
					return property.Category == category && property.Scope == "workspace_session" && property.ArtifactID == "skills/"+name && property.Property == "winner" && property.Value == "package"
				}) {
					t.Fatalf("%s omitted the Codex %s evidence: %+v", filepath.Base(host), category, receipt.Properties)
				}
			}
			if host == goHost {
				recordGoParity(t, "properties.json", nativeProbeProperties(receipt.Properties))
			}
			if _, err := environment.LoadReceipt(folder, receipt.ReceiptID); err != nil {
				t.Fatalf("%s wrote an unreadable receipt: %v", filepath.Base(host), err)
			}
			receipt.ReceiptID, receipt.CreatedAt, receipt.DiagnosticRefs = "", time.Time{}, nil
			for i := range receipt.Properties {
				receipt.Properties[i].EvidenceRef, receipt.Properties[i].EvidenceDigest = "", ""
			}
			if host == goHost {
				expected = receipt
			} else if !reflect.DeepEqual(receipt, expected) {
				t.Fatalf("Codex receipt Rust %+v, Go %+v", receipt, expected)
			}
		}
	})
	t.Run("eject_remove", func(t *testing.T) {
		setParityAgentpackHome(t, root, "eject-home")
		const definitionText = "name = \"fixture\"\n"
		const lockText = "lockfile_version = 2\n"
		files := map[string]string{
			"agentpack.toml":                 definitionText,
			"pack.lock":                      lockText,
			".agentpack/eject/stage/fixture": "copied staging\n",
			".agentpack/eject/manifest.json": `{"version":1,"files":[".claude/skills/demo/SKILL.md"],"json_entries":[{"file":".claude/settings.json","path":["enabledMcpjsonServers"],"value":"demo"}],"json_keys":[{"file":".mcp.json","path":["mcpServers","demo"]}],"toml_keys":[{"file":".codex/config.toml","path":["mcp_servers","demo"]}],"blocks":["AGENTS.md"],"created":[".mcp.json"]}`,
			".claude/skills/demo/SKILL.md":   "ejected skill\n",
			".claude/settings.json":          "{\n  // personal\n  \"model\": \"fixture\",\n  \"enabledMcpjsonServers\": [\"personal\", \"demo\"],\n}\n",
			".mcp.json":                      `{"mcpServers":{"demo":{"command":"cat"}}}`,
			".codex/config.toml":             "# personal\nmodel = \"fixture\"\n\n[mcp_servers.demo]\ncommand = \"cat\"\n",
			"AGENTS.md":                      "# Mine\n\n<!-- agentpack:eject:begin -->\nbundle\n<!-- agentpack:eject:end -->\n",
		}
		recordGoParity(t, "files.json", []map[string]string{files})
		results := map[string]result{}
		for engine, executable := range map[string]string{"go": goHost, "rust": rust} {
			dir := filepath.Join(root, "eject-"+engine)
			for name, text := range files {
				file := filepath.Join(dir, name)
				if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(file, []byte(text), 0600); err != nil {
					t.Fatal(err)
				}
			}
			args := []string{"--workspace", dir, "eject", "--remove"}
			results[engine] = run(t, executable, args)
			if results[engine].code != 0 {
				t.Fatalf("%s eject --remove: %+v", engine, results[engine])
			}
			for _, name := range []string{".claude/skills/demo", ".mcp.json", ".agentpack/eject"} {
				if _, err := os.Stat(filepath.Join(dir, name)); !os.IsNotExist(err) {
					t.Errorf("%s left %s: %v", engine, name, err)
				}
			}
			for name, want := range map[string]string{"agentpack.toml": definitionText, "pack.lock": lockText, "AGENTS.md": "# Mine\n"} {
				if got, err := os.ReadFile(filepath.Join(dir, name)); err != nil || string(got) != want {
					t.Errorf("%s changed %s: %q, %v", engine, name, got, err)
				}
			}
			settings, err := os.ReadFile(filepath.Join(dir, ".claude/settings.json"))
			if err != nil || !bytes.Contains(settings, []byte("// personal")) || !bytes.Contains(settings, []byte(`"personal"`)) || bytes.Contains(settings, []byte(`"demo"`)) {
				t.Errorf("%s changed personal settings: %q, %v", engine, settings, err)
			}
			config, err := os.ReadFile(filepath.Join(dir, ".codex/config.toml"))
			var decoded map[string]any
			parseErr := toml.Unmarshal(config, &decoded)
			if err != nil || parseErr != nil || !reflect.DeepEqual(decoded, map[string]any{"model": "fixture"}) {
				t.Errorf("%s retained an ejected TOML key: %q, read %v, parse %v", engine, config, err, parseErr)
			}
			if engine == "rust" && !bytes.Contains(config, []byte("# personal")) {
				t.Error("Rust removed a personal TOML comment")
			}
		}
		recordGoParity(t, "commands.json", []cliRecording{observe([]string{"--workspace", "$ROOT/eject", "eject", "--remove"}, results["go"])})
		compare(t, []string{"eject", "--remove"}, results["rust"], results["go"])
	})

	t.Run("marketplace_add_all", func(t *testing.T) {
		assertHomes(t)
		testRustMarketplaceAddAll(t, root, func(t *testing.T, args []string) (int, string, string) {
			result := run(t, rust, args)
			return result.code, result.stdout, result.stderr
		})
	})
	t.Run("split_roots", func(t *testing.T) {
		setParityAgentpackHome(t, root, "split-roots-home")
		definition := filepath.Join(root, "split-definition")
		for _, dir := range []string{definition, workspace} {
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
		}
		if err := manifest.WriteStub(definition, "split-definition", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		if err := lockfile.Init(definition, "split-definition", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		manifestPath := paths.ManifestPath(definition)
		data, err := os.ReadFile(manifestPath)
		if err != nil {
			t.Fatal(err)
		}
		data = append(data, []byte("\n[modes.fixture]\nenable = [\".agents:skills/fixture/SKILL.md\"]\n")...)
		if err := os.WriteFile(manifestPath, data, 0600); err != nil {
			t.Fatal(err)
		}
		authored := filepath.Join(workspace, ".agents", "skills", "fixture")
		if err := os.MkdirAll(authored, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(authored, "SKILL.md"), []byte("fixture\n"), 0600); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if err := os.RemoveAll(filepath.Join(workspace, ".agents")); err != nil {
				t.Error(err)
			}
		})
		empty := filepath.Join(root, "empty-definition")
		if err := os.Mkdir(empty, 0700); err != nil {
			t.Fatal(err)
		}
		t.Run("bound_missing_definition", func(t *testing.T) {
			bound := filepath.Join(root, "empty-bound-definition")
			checkout := filepath.Join(root, "bound-workspace")
			for _, dir := range []string{bound, checkout} {
				if err := os.Mkdir(dir, 0700); err != nil {
					t.Fatal(err)
				}
			}
			if err := environment.SaveBinding(environment.Binding{
				Environment: "missing", DefinitionRoot: bound, WorkspaceRoot: checkout,
			}); err != nil {
				t.Fatal(err)
			}
			args := []string{"--workspace", checkout, "add", "./not-installed"}
			want := run(t, goHost, args)
			if want.code != 1 || !strings.Contains(want.stderr, "No agentpack.toml or pack.lock found from") || !strings.Contains(want.stderr, bound) {
				t.Fatalf("Go missing bound definition: %+v", want)
			}
			compare(t, args, run(t, rust, args), want)
			if entries, err := os.ReadDir(bound); err != nil || len(entries) != 0 {
				t.Fatalf("add mutated a missing bound definition: %v, %v", entries, err)
			}
		})
		for _, args := range [][]string{
			{"list", "--workspace", empty, "--definition-root", definition},
			{"list", "--definition-root", empty, "--workspace", definition},
			{"list", "--project-root", definition, "--workspace", empty},
			{"list", "--project-root", empty, "--workspace", definition},
			{"list", "--env", definition, "--workspace", empty},
			{"list", "--env", definition, "--definition-root", empty},
			{"list", "--env", definition, "--definition-root", empty, "--workspace", filepath.Join(empty, "missing")},
			{"sync", "--dry-run", "--mode", "absent", "--definition-root", definition},
			{"sync", "--dry-run", "--mode", "fixture", "--definition-root", definition, "--workspace", workspace},
			{"sync", "--dry-run", "--mode", "fixture", "--definition-root", definition, "--workspace", empty},
			{"--strict-external", "agy", "--workspace", definition},
			{"cursor-agent", "--strict-external", "--workspace", definition},
		} {
			compare(t, args, run(t, rust, args), run(t, goHost, args))
		}
	})
	t.Run("manifest_compatibility", func(t *testing.T) {
		setParityAgentpackHome(t, root, "manifest-compatibility")
		dir := t.TempDir()
		args := []string{"--workspace", dir, "mode", "show", "test"}
		for _, fixture := range []struct {
			name, manifest string
			status         int
		}{
			{"empty_base_and_ignored_field", "[modes.test]\nbase = ''\n[dependencies]\n'github.com/test/repo' = { future = 'ignored' }\n", 0},
			{"invalid_mode_base", "[modes.test]\nbase = 'bad'\n", 1},
			{"invalid_library_field", "[dependencies]\n'library/test' = { typo = 'value' }\n", 1},
			{"invalid_dependency_field", "[dependencies]\n'github.com/test/repo' = { typo = false }\n", 1},
			{"invalid_dependency_type", "[dependencies]\n'github.com/test/repo' = false\n", 1},
			{"valid_app_and_environment", "[modes.test]\n[apps.site]\nrun = 'serve'\nfuture = true\n[env]\nLOGIN = { secret = true, optional = true }\n", 0},
			{"invalid_app", "[modes.test]\n[apps.site]\nrun = ''\n", 1},
			{"invalid_reserved_app_environment", "[modes.test]\n[env]\nPATH = 'no'\n", 1},
			{"invalid_vault_declaration", "[modes.test]\n[env]\nLOGIN = { secret = false }\n", 1},
		} {
			t.Run(fixture.name, func(t *testing.T) {
				if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte(fixture.manifest), 0600); err != nil {
					t.Fatal(err)
				}
				want := run(t, goHost, args)
				if want.code != fixture.status {
					t.Fatalf("Go manifest status: %+v", want)
				}
				compare(t, args, run(t, rust, args), want)
			})
		}
	})
	t.Run("mcp_file_warnings", func(t *testing.T) {
		setParityAgentpackHome(t, root, "mcp-file-warnings")
		project := filepath.Join(root, "mcp-warning-project")
		if err := os.MkdirAll(filepath.Join(project, ".agents"), 0700); err != nil {
			t.Fatal(err)
		}
		if err := manifest.WriteStub(project, "mcp-warnings", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		if err := lockfile.Init(project, "mcp-warnings", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		const definitions = "{ // parsed with comments and trailing commas\n\"mcpServers\": { \"broken\": [\"not a server\"], \"empty\": {}, \"keep\": { \"command\": \"tool\", \"unsupported\": \"fixture value\", }, }, }"
		if err := os.WriteFile(filepath.Join(project, ".agents", "mcp.json"), []byte(definitions), 0600); err != nil {
			t.Fatal(err)
		}
		args := []string{"--workspace", project, "--no-progress", "mcp", "list"}
		inspect := func(binary string) result {
			t.Helper()
			got := run(t, binary, args)
			var warnings []string
			for _, line := range strings.Split(strings.TrimSpace(got.stderr), "\n") {
				_, warning, ok := strings.Cut(line, "warning: ")
				if !ok || strings.Contains(line, "fixture value") {
					t.Fatalf("%s unexpected diagnostic %q", filepath.Base(binary), line)
				}
				warnings = append(warnings, warning)
			}
			if got.code != 0 || !strings.Contains(got.stdout, "keep") || len(warnings) != 3 {
				t.Fatalf("%s malformed server isolation: %+v", filepath.Base(binary), got)
			}
			got.stderr = strings.Join(warnings, "\n")
			return got
		}
		compare(t, args, inspect(rust), inspect(goHost))
	})
	t.Run("definition_bytes", func(t *testing.T) {
		registry := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.EscapedPath() != "/@agentpack%2Ffixture/latest" {
				w.WriteHeader(http.StatusNotFound)
				return
			}
			_, _ = fmt.Fprint(w, `{"version":"1.2.3","dist":{"integrity":"sha512-fixture"}}`)
		}))
		t.Cleanup(registry.Close)
		t.Setenv("npm_config_registry", registry.URL)
		matrix := [][]string{
			{"init", "--name", "fixture", "--version", "1.2.3"},
			{"init", "--name", "exists"},
			{"add", "invalid", "--plugin", "fixture"},
			{"add", "./fixture"},
			{"lock", "--update", "--allow-unpinned-mcp"},
			{"list"},
			{"list", "--quiet"},
			{"--project-root", workspace, "list", "--workspace", workspace, "--definition-root", workspace},
			{"update", "fixture"},
			{"update"},
			{"mode", "list"},
			{"mode", "list", "--quiet"},
			{"mode", "show", "default", "--quiet"},
			{"mode", "create", "release"},
			{"mode", "disable", "release", "package:fixture"},
			{"mode", "enable", "release", "package-path:fixture:SKILL.md"},
			{"mode", "base", "release", "none"},
			{"mode", "show", "release"},
			{"sync", "--dry-run", "--mode", "release"},
			{"mcp", "add", "local", "--command", "cat", "--env", "A=B", "--", "--help"},
			{"mcp", "add", "remote", "--url", "https://example.test/mcp", "--header", "X-Test=fixture", "--type=http", "--allow-unpinned"},
			{"mcp", "add", "npm", "--command", "bunx", "--", "@agentpack/fixture@latest"},
			{"mcp", "add", "unpinned", "--command", "bunx", "--allow-unpinned", "--", "other@latest"},
			{"mcp", "remove", "unpinned"},
			{"mcp", "add", "missing", "--command", "bunx", "--", "missing@latest"},
			{"lock", "--allow-unpinned-mcp"},
			{"mcp", "list"},
			{"mcp", "list", "--quiet"},
			{"mcp", "remove", "local"},
			{"mcp", "remove", "missing"},
			{"mcp", "remove", "npm"},
			{"remove", "fixture"},
			{"mode", "delete", "release"},
			{"sync", "--dry-run"},
			{"sync", "--verify-only"},
		}
		type snapshot struct {
			result
			manifest, lock string
		}
		snapshotAt := func(actual result) snapshot {
			t.Helper()
			read := func(name string) string {
				data, err := os.ReadFile(filepath.Join(workspace, name))
				if err != nil {
					t.Fatal(err)
				}
				return string(data)
			}
			return snapshot{actual, read("agentpack.toml"), read("pack.lock")}
		}
		setParityAgentpackHome(t, root, "go-home")
		want := make([]snapshot, 0, len(matrix))
		for _, args := range matrix {
			want = append(want, snapshotAt(run(t, goHost, append([]string{"--no-progress"}, args...))))
		}
		if goParityFixtureDir(t) != "" {
			var steps []cliRecording
			replace := strings.NewReplacer(root, "$ROOT", registry.URL, "$NPM")
			for i, out := range want {
				step := observe(append([]string{"--no-progress"}, matrix[i]...), out.result, registry.URL, "$NPM")
				step.Manifest = replace.Replace(out.manifest)
				step.Lock = replace.Replace(out.lock)
				steps = append(steps, step)
			}
			recordGoParity(t, "commands.json", steps)
		}
		for _, file := range []string{"agentpack.toml", "pack.lock"} {
			if err := os.Remove(filepath.Join(workspace, file)); err != nil {
				t.Fatal(err)
			}
		}
		setParityAgentpackHome(t, root, "rust-home")
		for i, args := range matrix {
			got := snapshotAt(run(t, rust, append([]string{"--no-progress"}, args...)))
			compare(t, args, got.result, want[i].result)
			if got.manifest != want[i].manifest {
				t.Errorf("%q changed manifest bytes\nRust:\n%s\nGo:\n%s", args, got.manifest, want[i].manifest)
			}
			if got.lock != want[i].lock {
				t.Errorf("%q changed lock bytes\nRust:\n%s\nGo:\n%s", args, got.lock, want[i].lock)
			}
		}
	})
	t.Run("lockfile_compatibility", func(t *testing.T) {
		setParityAgentpackHome(t, root, "lockfile-home")
		definition := filepath.Join(root, "lockfile-project")
		if err := os.Mkdir(definition, 0700); err != nil {
			t.Fatal(err)
		}
		if err := manifest.WriteStub(definition, "lockfile-project", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		path := paths.LockPath(definition)
		for _, fixture := range []struct{ lock, action string }{
			{"lockfile-version = 2\n", "list"},
			{"lockfile_version = 2\nlockfile-version = 3\n", "list"},
			{"lockfile_version = 5\n", "list"},
			{"lockfile_version = 2\nfuture = true\n[config]\nunknown = true\n", "list"},
			{"lockfile_version = 3\n[[packages]]\nmodule = 'fixture'\nkind = 'skill'\ncontent_hash = ''\n", "lock"},
		} {
			if err := os.WriteFile(path, []byte(fixture.lock), 0600); err != nil {
				t.Fatal(err)
			}
			args := []string{"--definition-root", definition, "--no-progress", fixture.action}
			compare(t, args, run(t, rust, args), run(t, goHost, args))
			if data, err := os.ReadFile(path); err != nil || string(data) != fixture.lock {
				t.Fatalf("%q changed the lockfile: %q, %v", args, data, err)
			}
		}
	})
	t.Run("staged_drift", func(t *testing.T) {
		if runtime.GOOS == "windows" {
			t.Skip("requires the Unix PM staged manifest operation")
		}
		setParityAgentpackHome(t, root, "verify-home")
		projectRoot := filepath.Join(root, "staged-project")
		if err := os.Mkdir(projectRoot, 0700); err != nil {
			t.Fatal(err)
		}
		for name, data := range map[string]string{"agentpack.toml": "name = \"drift\"\n", "pack.lock": "lockfile_version = 2\n"} {
			if err := os.WriteFile(filepath.Join(projectRoot, name), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		project := sha256.Sum256([]byte(projectRoot))
		hash := fmt.Sprintf("%x", project[:8])
		state := filepath.Join(os.Getenv("AGENTPACK_HOME"), "projects", hash)
		stage := filepath.Join(os.Getenv("AGENTPACK_STAGING_ROOT"), "projects", hash, "modes", "default", "grok", "agentpack-bundle")
		path := filepath.Join(stage, "skills", "fixture", "SKILL.md")
		for _, dir := range []string{state, filepath.Dir(path)} {
			if err := os.MkdirAll(dir, 0700); err != nil {
				t.Fatal(err)
			}
		}
		digest := sha256.Sum256([]byte("old"))
		record := fmt.Sprintf(`{"grok":{"skills/fixture/SKILL.md":{"kind":"f","size":3,"digest":"%x"}}}`, digest)
		if err := os.WriteFile(filepath.Join(state, "staged-default.json"), []byte(record), 0600); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte("new"), 0600); err != nil {
			t.Fatal(err)
		}
		args := []string{"--workspace", projectRoot, "sync", "--verify-only"}
		want := run(t, goHost, args)
		if want.code == 0 || !strings.Contains(want.stderr, "modified  "+path) {
			t.Fatalf("Go did not detect the staged change: %+v", want)
		}
		observations := []cliRecording{observe(args, want, path, "$STAGED_FILE")}
		recordGoParity(t, "inventory.json", []string{record})
		compare(t, args, run(t, rust, args), want)
		generation, err := paths.BeginStagingGeneration(projectRoot, "default")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(generation.Abort)
		t.Cleanup(func() { _ = paths.ReleaseStagingSelections(filepath.Dir(filepath.Dir(generation.Root()))) })
		if err := os.Rename(filepath.Dir(stage), filepath.Join(generation.Root(), "grok")); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(generation.Root(), ".staged.json"), []byte(record), 0600); err != nil {
			t.Fatal(err)
		}
		if err := generation.Commit(); err != nil {
			t.Fatal(err)
		}
		want = run(t, goHost, args)
		if want.code == 0 || !strings.Contains(want.stderr, "modified  "+filepath.Join(generation.Root(), "grok", "agentpack-bundle", "skills", "fixture", "SKILL.md")) {
			t.Fatalf("Go did not detect the change in the published generation: %+v", want)
		}
		observations = append(observations, observe(args, want, filepath.Join(generation.Root(), "grok", "agentpack-bundle", "skills", "fixture", "SKILL.md"), "$STAGED_FILE"))
		recordGoParity(t, "commands.json", observations)
		compare(t, args, run(t, rust, args), want)
	})
	t.Run("projected_artifact_contract", func(t *testing.T) {
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
			t.Skip("requires Unix staging")
		}
		project, source := t.TempDir(), t.TempDir()
		write := func(root, name, data string) {
			t.Helper()
			file := filepath.Join(root, name)
			if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(file, []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		write(project, "agentpack.toml", "name = 'artifact-fixture'\n")
		write(project, ".agents/skills/authored/SKILL.md", "---\nname: authored\ndescription: Authored skill\n---\nAuthored body\n")
		write(project, ".agents/commands/project-check.md", "---\nname: Project check\ndescription: Check project files\n---\nCheck project files.\n")
		write(project, ".agents/agents/team/project-review.md", "---\nname: Project review\ndescription: Review project files\n---\nReview project files.\n")
		write(project, ".agents/rules/team/workspace.mdc", "---\ndescription: Review workspace inputs\n---\nReview workspace inputs.\n")
		write(project, ".agents/mcp.json", "{\n// Workspace MCP source\n\"authored\":{\"url\":\"http://127.0.0.1:1/sse\",\"type\":\"sse\",\"credential\":\"fixture-login-reference\"},\n}\n")
		write(source, ".claude-plugin/plugin.json", `{"name":"fixture","commands":"command-variants/*.md"}`)
		write(source, "command-variants/inspect.md", "---\nname: Inspect\ndescription: Inspect changes\nallowed-tools: [Read, Grep]\nargument-hint: [revision] [path]\n# Comment outside the malformed field.\narguments:\n  revision: HEAD\n---\nInspect the changes.\n")
		write(source, ".opencode/agents/team/review.md", "---\nname: Review\ndescription: Review changes\n---\nReview the changes.\n")
		write(source, ".claude/skills/native-skill/SKILL.md", "---\nname: Native skill\ndescription: Native-prefixed package skill\nlicense: MIT\nfixture-only: ignored\n---\nUse native guidance.\n")
		write(source, "rules/scoped.mdc", "---\ndescription: Review Go code\nglobs: ['**/*.go']\nlicense: MIT\nfixture-only: ignored\n---\nCheck the changed code.\n")
		write(source, ".cursor/rules/review.mdc", "---\ndescription: Review rule before the agent\n---\nApply the review rule.\n")
		write(source, ".mcp.json", "{\"service\":{\"command\":\"fixture-tool\",\"cwd\":\"/fixture\"}}")
		write(source, ".lsp.json", `{"fixture":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/lsp.js"],"extensionToLanguage":{".go":"go"},"restartOnCrash":true},"incomplete":{"command":"node"}}`)
		write(source, "lsp.js", "fixture server input")
		key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:preflight-projections")
		if err != nil {
			t.Fatal(err)
		}
		definition := lockfile.EmptyForProject(project)
		definition.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
		if err := definition.Save(project); err != nil {
			t.Fatal(err)
		}
		if goParityFixtureDir(t) != "" {
			paths := strings.NewReplacer(cache.FileURL(source), "file://$ROOT/source")
			recordGoParity(t, "project.json", captureStagingReplayTree(t, project, "project", paths))
			recordGoParity(t, "source.json", captureStagingReplayTree(t, source, "source", strings.NewReplacer()))
			recordGoParity(t, "cache.json", captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), "cache", key), filepath.Join("cache", key), strings.NewReplacer()))
		}
		for _, target := range []string{"claude", "codex", "cursor", "agy", "opencode", "omp", "grok"} {
			t.Run(target, func(t *testing.T) {
				if harnessLibraries[target] == "" {
					t.Skipf("set candidate %s library", target)
				}
				command, agent, rule := "command", "agent", "rule"
				if target == "codex" || target == "agy" {
					command = "skill"
				}
				if target == "codex" {
					agent = "skill"
				}
				if target != "agy" && target != "cursor" && target != "omp" {
					rule = "skill"
				}
				write(project, "contract.json", fmt.Sprintf(`{"schema_version":1,"requirements":[
					{"id":"command","selector":{"category":%q,"name":"inspect"},"predicate":"present"},
					{"id":"agent","selector":{"category":%q,"name":"review"},"predicate":"present"},
					{"id":"rule","selector":{"category":%q,"name":"scoped"},"predicate":"present"},
					{"id":"native-skill","selector":{"category":"skill","name":"native-skill"},"predicate":"present"}
					]}`, command, agent, rule))
				args := []string{"--workspace", project, "preflight", "--target", target, "--contract", filepath.Join(project, "contract.json"), "--json"}
				inspect := func(binary string) (map[string]environment.ArtifactRecord, environment.Report) {
					response := run(t, binary, args)
					var report environment.Report
					if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
						t.Fatalf("%s: %+v: %v", binary, response, err)
					}
					artifacts := map[string]environment.ArtifactRecord{}
					for _, item := range report.Artifacts {
						if item.Kind == "mcp_server" {
							if target == "claude" {
								artifacts[item.ID] = item
							}
						} else if item.Module == "local/fixture" || item.Module == ".agents" {
							artifacts[item.ID] = item
						}
					}
					return artifacts, report
				}
				want, goReport := inspect(goHost)
				if goParityFixtureDir(t) != "" {
					contract, err := os.ReadFile(filepath.Join(project, "contract.json"))
					if err != nil {
						t.Fatal(err)
					}
					recordGoParity(t, "contract.json", []string{string(contract)})
					value, err := json.Marshal(map[string]any{"artifacts": want, "contract_results": goReport.ContractResults})
					if err != nil {
						t.Fatal(err)
					}
					recordGoParity(t, "report.json", []json.RawMessage{json.RawMessage(strings.NewReplacer(project, "$ROOT/project", source, "$ROOT/source").Replace(string(value)))})
				}
				got, rustReport := inspect(rust)
				count := 6
				if target == "claude" || target == "codex" {
					count += 3
				}
				if target == "claude" {
					count += 3
				}
				if len(want) != count || !reflect.DeepEqual(got, want) {
					t.Fatalf("Rust artifact plan %+v differs from Go %+v. Rust findings: %+v. Go findings: %+v", got, want, rustReport.Findings, goReport.Findings)
				}
				if len(goReport.ContractResults) != 4 || !reflect.DeepEqual(rustReport.ContractResults, goReport.ContractResults) {
					t.Fatalf("Rust contract %+v differs from Go %+v", rustReport.ContractResults, goReport.ContractResults)
				}
				for _, outcome := range rustReport.ContractResults {
					if outcome.Result != "satisfied" {
						t.Fatalf("contract outcome %+v", outcome)
					}
				}
				if target == "claude" || target == "grok" || target == "omp" || target == "opencode" {
					lsp := func(report environment.Report) map[string]environment.ArtifactRecord {
						files := map[string]environment.ArtifactRecord{}
						for _, item := range report.Artifacts {
							if item.Kind == "lsp_file" || item.Kind == "lsp_omission" {
								files[item.ID] = item
							}
						}
						return files
					}
					wantLSP, gotLSP := lsp(goReport), lsp(rustReport)
					count := 2
					if target == "opencode" || target == "grok" {
						count++
					}
					if len(wantLSP) != count || !reflect.DeepEqual(gotLSP, wantLSP) {
						t.Fatalf("Rust %s LSP plan %+v, Go %+v", target, gotLSP, wantLSP)
					}
				}
				if target != "claude" {
					const syntheticSecret = "fixture-remote-mcp-secret"
					if target == "cursor" {
						home := os.Getenv("HOME")
						write(home, ".cursor/cli-config.json", `{"settings":[true,null,17,"`+syntheticSecret+`"]}`)
						write(home, ".cursor/mcp.json", `{
	// This native definition wins over the authored MCP server.
	"mcpServers": {"authored": {"command":"native-fixture","env":{"FIXTURE_VALUE":"`+syntheticSecret+`"}}},
}`)
						t.Cleanup(func() {
							for _, name := range []string{"cli-config.json", "mcp.json"} {
								if err := os.Remove(filepath.Join(home, ".cursor", name)); err != nil {
									t.Error(err)
								}
							}
						})
					} else if target == "grok" || target == "codex" {
						home := os.Getenv("HOME")
						seed := "." + target + "/config.toml"
						write(home, seed, `[plugins]
enabled = ['fixture-native']
[mcp_servers.authored]
command = 'native-fixture'
[mcp_servers.authored.env]
FIXTURE_VALUE = '`+syntheticSecret+`'
`)
						t.Cleanup(func() {
							if err := os.Remove(filepath.Join(home, seed)); err != nil {
								t.Error(err)
							}
						})
					} else if target == "opencode" {
						fake := filepath.Join(project, "fixture-opencode")
						write(project, "fixture-opencode", "#!/bin/sh\nprintf '2.1.0\\n'\n")
						if err := os.Chmod(fake, 0700); err != nil {
							t.Fatal(err)
						}
						t.Setenv("OPENCODE_PATH", fake)
						t.Setenv("AGENTPACK_FIXTURE_SERVER", "authored")
						native := os.Getenv("OPENCODE_CONFIG_DIR")
						write(native, "opencode.json", `{"mcp":{"{env:AGENTPACK_FIXTURE_SERVER}":{"type":"local","command":["native-fixture"],"environment":{"FIXTURE_VALUE":"`+syntheticSecret+`"}}},"lsp":{"fixture":{"command":["native-lsp"],"extensions":[".go"]}}}`)
						t.Cleanup(func() {
							if err := os.Remove(filepath.Join(native, "opencode.json")); err != nil {
								t.Error(err)
							}
						})
					}
					write(project, "agentpack.toml", `name = 'artifact-fixture'
[mcp.servers.remote]
url = "http://127.0.0.1:1/remote"
oauth = { client_id = "fixture-client", client_secret = "`+syntheticSecret+`", callback_port = 1222, scopes = ["read"], metadata_url = "http://127.0.0.1:1/metadata" }
`)
					t.Cleanup(func() { write(project, "agentpack.toml", "name = 'artifact-fixture'\n") })
					readMCP := func(binary string) (map[string]environment.ArtifactRecord, []environment.Finding) {
						t.Helper()
						response := run(t, binary, args)
						if strings.Contains(response.stdout+response.stderr, syntheticSecret) {
							t.Fatal("preflight exposed a synthetic MCP secret")
						}
						var report environment.Report
						if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
							t.Fatalf("preflight failed: %v: %+v", err, response)
						}
						records := map[string]environment.ArtifactRecord{}
						for _, item := range report.Artifacts {
							if item.Kind == "mcp_file" || item.Kind == "mcp_server" || item.Kind == "settings_seed" || item.Kind == "settings_section" {
								records[item.ID] = item
							}
							if target == "opencode" && strings.HasPrefix(item.Kind, "lsp_") {
								records[item.ID] = item
							}
						}
						var warnings []environment.Finding
						for _, finding := range report.Findings {
							if finding.Code == "MCP_RENDER_WARNING" {
								warnings = append(warnings, finding)
							}
						}
						return records, warnings
					}
					want, wantWarnings := readMCP(goHost)
					got, gotWarnings := readMCP(rust)
					files, warnings := 4, 1
					switch target {
					case "cursor", "grok":
						files, warnings = 6, 2
					case "codex":
						files = 5
					case "opencode":
						files = 7
						if winner := want["lsp:opencode:fixture"]; !winner.Omitted || winner.Winner != "user" {
							t.Fatalf("Go did not select the native OpenCode LSP: %+v", winner)
						}
					}
					if target == "cursor" || target == "grok" || target == "codex" || target == "opencode" {
						if want["mcp:authored:"+target].Winner != "user" {
							t.Fatalf("Go did not select the native %s MCP server: %+v", target, want)
						}
					}
					if len(want) != files || len(wantWarnings) != warnings || !reflect.DeepEqual(got, want) || !reflect.DeepEqual(gotWarnings, wantWarnings) {
						t.Fatalf("Rust %s MCP plan %+v and warnings %+v, Go %+v and warnings %+v", target, got, gotWarnings, want, wantWarnings)
					}
				}
				if target == "claude" {
					const base = "name = 'artifact-fixture'\n"
					write(project, "agentpack.toml", base+`
[modes.audit]
base = "all"
enable = ["package-path:local/fixture:command-variants/inspect.md"]
disable = ["package:local/fixture", ".agents:rules/team/workspace.mdc", ".agents:mcp.json"]
`)
					t.Cleanup(func() { write(project, "agentpack.toml", base) })
					args = append(args, "--mode", "audit")
					want, goReport = inspect(goHost)
					got, rustReport = inspect(rust)
					if !reflect.DeepEqual(got, want) || !reflect.DeepEqual(rustReport.ContractResults, goReport.ContractResults) {
						t.Fatalf("selected path plan Rust %+v, Go %+v", got, want)
					}
					if got["local/fixture:command-variants/inspect.md"].Omitted || !got["local/fixture:.opencode/agents/team/review.md"].Omitted || !got[".agents:rules/team/workspace.mdc:claude"].Omitted {
						t.Fatalf("artifact selectors did not apply: %+v", got)
					}
					if _, present := got["mcp:authored:claude"]; present {
						t.Fatal("excluded authored MCP file contributed to preflight")
					}
				}
			})
		}
		t.Run("native_mcp_and_lsp", func(t *testing.T) {
			for target, library := range harnessLibraries {
				if library == "" {
					t.Skipf("set candidate %s library for a full preflight", target)
				}
			}
			const marker = "fixture-native-mcp-secret"
			const base = "name = 'artifact-fixture'\n"
			write(project, "agentpack.toml", base+`[mcp.servers.remote]
url = 'http://127.0.0.1:1/remote'
oauth = {client_id = 'fixture-client', client_secret = '`+marker+`', callback_port = 1222, metadata_url = 'http://127.0.0.1:1/metadata'}
`)
			t.Cleanup(func() { write(project, "agentpack.toml", base) })
			binary := filepath.Join(project, "fixture-opencode")
			version := func(value string) {
				t.Helper()
				if err := os.WriteFile(binary, []byte("#!/bin/sh\nprintf '%s\\n' "+value+"\n"), 0700); err != nil {
					t.Fatal(err)
				}
			}
			version("0.1.0")
			t.Setenv("OPENCODE_PATH", binary)
			home := os.Getenv("HOME")
			write(home, ".codex/config.toml", "[mcp_servers.authored]\ncommand = 'native-fixture'\n[mcp_servers.authored.env]\nVALUE = '"+marker+"'\n")
			write(home, ".grok/config.toml", "[features]\nlsp_tools = false\n[plugins]\nenabled = ['fixture-native']\n[mcp_servers.authored]\ncommand = 'native-fixture'\n")
			openCode := filepath.Join(os.Getenv("XDG_CONFIG_HOME"), "opencode", "opencode.json")
			write(filepath.Dir(openCode), filepath.Base(openCode), `{"mcp":{"authored":{"type":"local","command":["native-fixture"]}},"lsp":{"fixture":{"command":["native-lsp"]}}}`)
			for _, path := range []string{filepath.Join(home, ".codex/config.toml"), filepath.Join(home, ".grok/config.toml"), openCode} {
				t.Cleanup(func() {
					if err := os.Remove(path); err != nil {
						t.Error(err)
					}
				})
			}
			contract := filepath.Join(t.TempDir(), "contract.json")
			write(filepath.Dir(contract), filepath.Base(contract), `{"schema_version":1,"requirements":[]}`)
			read := func(binary string, flags []string) map[string]environment.ArtifactRecord {
				t.Helper()
				response := run(t, binary, append([]string{"--workspace", project, "preflight", "--json", "--contract", contract}, flags...))
				var report environment.Report
				if err := json.Unmarshal([]byte(response.stdout), &report); err != nil || response.code != 0 || !report.OK {
					t.Fatalf("%s: %v: %+v", binary, err, response)
				}
				if strings.Contains(response.stdout+response.stderr, marker) {
					t.Fatalf("%s preflight revealed the native MCP environment value", binary)
				}
				records := map[string]environment.ArtifactRecord{}
				for _, item := range report.Artifacts {
					if strings.HasPrefix(item.Kind, "mcp_") || strings.HasPrefix(item.Kind, "lsp_") || strings.HasPrefix(item.Kind, "settings_") {
						if _, ok := records[item.ID]; ok {
							t.Fatalf("%s reported %s twice", binary, item.ID)
						}
						records[item.ID] = item
					}
				}
				return records
			}
			comparePlans := func(flags ...string) map[string]environment.ArtifactRecord {
				t.Helper()
				want, got := read(goHost, flags), read(rust, flags)
				for id, item := range want {
					if !reflect.DeepEqual(item, got[id]) {
						t.Errorf("%s\nGo:   %+v\nRust: %+v", id, item, got[id])
					}
				}
				for id, item := range got {
					if _, ok := want[id]; !ok {
						t.Errorf("extra artifact %s: %+v", id, item)
					}
				}
				return want
			}
			want := comparePlans()
			for _, target := range []string{"codex", "grok", "opencode"} {
				if want["mcp:authored:"+target].Winner != "user" || want["mcp:service:"+target].Module != "local/fixture" {
					t.Fatalf("Go %s fixture did not exercise native precedence and packaged MCP: %+v", target, want)
				}
			}
			if want["lsp:opencode:fixture"].Winner != "user" || want["lsp-file:grok:lsp.json"].Kind != "lsp_file" {
				t.Fatalf("Go fixture did not exercise native and packaged LSP: %+v", want)
			}
			write(filepath.Dir(openCode), filepath.Base(openCode), `{}`)
			version("2.0.0")
			t.Setenv("OPENCODE_CONFIG_CONTENT", `{"mcp":{"authored":{"type":"local","command":["native-fixture"]}}}`)
			want = comparePlans("--target", "opencode")
			if want["mcp-file:opencode:agentpack-config.json"].Kind != "mcp_file" || want["lsp-file:opencode:agentpack-config.json"].Kind != "lsp_file" {
				t.Fatalf("Go fixture did not exercise OpenCode v2 projections: %+v", want)
			}
		})
		t.Run("any_target", func(t *testing.T) {
			for target, library := range harnessLibraries {
				if library == "" {
					t.Skipf("set candidate %s library for a full preflight", target)
				}
			}
			const local = ".agents/skills/native-skill/SKILL.md"
			write(project, local, "---\nname: native-skill\ndescription: Overrides package skill\n---\nAuthored body.\n")
			t.Cleanup(func() { _ = os.RemoveAll(filepath.Dir(filepath.Join(project, local))) })
			contract := filepath.Join(project, "contract.json")
			write(project, "contract.json", `{"schema_version":1,"requirements":[
				{"id":"package-source","selector":{"category":"agent","name":"review"},"predicate":"present"},
				{"id":"authored-wins","selector":{"category":"skill","name":"native-skill"},"predicate":"present"}
			]}`)
			args := []string{"--workspace", project, "preflight", "--contract", contract, "--json"}
			read := func(host string) (map[string]environment.ArtifactRecord, environment.Report) {
				response := run(t, host, args)
				var report environment.Report
				if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
					t.Fatalf("%s: %+v: %v", host, response, err)
				}
				artifacts := map[string]environment.ArtifactRecord{}
				for _, artifact := range report.Artifacts {
					switch artifact.Kind {
					case "plugin", "skill", "command", "agent", "rule":
						artifacts[artifact.ID] = artifact
					}
				}
				return artifacts, report
			}
			want, goReport := read(goHost)
			got, rustReport := read(rust)
			if !reflect.DeepEqual(got, want) || !reflect.DeepEqual(rustReport.ContractResults, goReport.ContractResults) {
				t.Fatalf("targetless artifact plan Rust %+v, Go %+v, Rust contract %+v, Go contract %+v", got, want, rustReport.ContractResults, goReport.ContractResults)
			}
			mcpRecords := func(report environment.Report) map[string]environment.ArtifactRecord {
				items := map[string]environment.ArtifactRecord{}
				for _, item := range report.Artifacts {
					if strings.HasPrefix(item.Kind, "mcp_") || strings.HasPrefix(item.Kind, "settings_") {
						items[item.ID] = item
					}
				}
				return items
			}
			wantMCP, gotMCP := mcpRecords(goReport), mcpRecords(rustReport)
			if len(wantMCP) != 28 || !reflect.DeepEqual(gotMCP, wantMCP) {
				t.Fatalf("full MCP plan differs. Rust %+v, Go %+v", gotMCP, wantMCP)
			}
			source := got["local/fixture:.claude/skills/native-skill/SKILL.md"]
			if !source.Omitted || source.OutputPath != "" || source.Winner != "project" {
				t.Fatalf("package source was not shadowed by the authored skill: %+v", source)
			}
			write(project, ".agents/claude/commands/project-check.md", "Native Claude command overridden by the common file.\n")
			write(project, ".agents/codex/rules/team/native.mdc", "---\ndescription: Native Codex rule\n---\nNative rule body.\n")
			write(project, ".agents/codex/skills/opt-in/SKILL.md", "---\nname: opt-in\ndescription: Native Codex skill\n---\nNative skill body.\n")
			const base = "name = 'artifact-fixture'\n"
			write(project, "agentpack.toml", base+`
[modes.native]
base = "all"
disable = [".agents:codex/skills/opt-in/SKILL.md"]
`)
			t.Cleanup(func() {
				write(project, "agentpack.toml", base)
				for _, native := range []string{"claude", "codex"} {
					_ = os.RemoveAll(filepath.Join(project, ".agents", native))
				}
			})
			args = append(args, "--mode", "native")
			want, goReport = read(goHost)
			got, rustReport = read(rust)
			if !reflect.DeepEqual(got, want) || !reflect.DeepEqual(rustReport.ContractResults, goReport.ContractResults) {
				t.Fatalf("native authored artifact plan Rust %+v, Go %+v", got, want)
			}
			nativeCommand := got[".agents:claude/commands/project-check.md:claude"]
			nativeRule := got[".agents:codex/rules/team/native.mdc:codex"]
			nativeSkill := got[".agents:codex/skills/opt-in/SKILL.md:codex"]
			if !nativeCommand.Omitted || nativeCommand.Reason != "overridden by .agents:commands/project-check.md:claude" ||
				nativeRule.OutputPath != "rules/team/native.mdc" || !nativeSkill.Omitted || nativeSkill.OutputPath != "" {
				t.Fatalf("native authored precedence or filtering failed: %+v, %+v, %+v", nativeCommand, nativeRule, nativeSkill)
			}
		})
		t.Run("ambient_skills", func(t *testing.T) {
			fakeHome := filepath.Join(root, "ambient-home")
			if err := os.Mkdir(fakeHome, 0700); err != nil {
				t.Fatal(err)
			}
			t.Setenv("HOME", fakeHome)
			write(project, "fixture-harness", "#!/bin/sh\nexit 0\n")
			if err := os.Chmod(filepath.Join(project, "fixture-harness"), 0700); err != nil {
				t.Fatal(err)
			}
			for _, key := range []string{"CLAUDE_CODE_PATH", "GROK_PATH"} {
				t.Setenv(key, filepath.Join(project, "fixture-harness"))
			}
			write(fakeHome, ".claude/skills/SCOPED/SKILL.md", "user skill\n")
			write(fakeHome, ".claude/skills/user-ambient/SKILL.md", "ambient user skill\n")
			write(project, ".claude/skills/SCOPED/SKILL.md", "project skill\n")
			write(project, ".claude/skills/project-ambient/SKILL.md", "ambient project skill\n")
			write(project, "contract.json", `{"schema_version":1,"requirements":[{"id":"controlled-ambient","selector":{"category":"skill","name":"user-ambient"},"predicate":"absent"}]}`)
			for _, policy := range []string{"local", "ci"} {
				for _, target := range []string{"claude", "grok"} {
					t.Run(target+"_"+policy, func(t *testing.T) {
						if target == "claude" && claudeLibrary == "" {
							t.Skip("set candidate Claude library")
						}
						if target == "grok" && harnessLibraries[target] == "" {
							t.Skip("set candidate Grok library")
						}
						args := []string{"--workspace", project, "preflight", "--target", target, "--policy", policy, "--json"}
						inspect := func(binary string) (map[string]environment.ArtifactRecord, map[string]environment.Finding) {
							response := run(t, binary, args)
							var report environment.Report
							if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
								t.Fatalf("%s: %v: %s", binary, err, response.stderr)
							}
							if len(report.ContractResults) != 1 || report.ContractResults[0].Result != "violated" {
								t.Fatalf("%s did not resolve ambient skill presence in the contract: %+v", binary, report.ContractResults)
							}
							artifacts := map[string]environment.ArtifactRecord{}
							for _, item := range report.Artifacts {
								if item.Module == "user" || item.Module == "project" || item.ID == "local/fixture:rules/scoped.mdc" {
									artifacts[item.ID] = item
								}
							}
							findings := map[string]environment.Finding{}
							for _, finding := range report.Findings {
								if finding.Code == "AMBIENT_ARTIFACT" || finding.Code == "CONFIG_SHADOWED" {
									findings[finding.Code+":"+finding.Winner+":"+finding.Source] = finding
								}
							}
							return artifacts, findings
						}
						want, goFindings := inspect(goHost)
						got, rustFindings := inspect(rust)
						winner := "user"
						if target == "claude" {
							winner = "project"
						}
						if item := want["local/fixture:rules/scoped.mdc"]; !item.Omitted || item.Winner != winner || len(goFindings) < 2 {
							t.Fatalf("Go fixture did not exercise ambient collisions: %+v, %+v", want, goFindings)
						}
						if !reflect.DeepEqual(got, want) || !reflect.DeepEqual(rustFindings, goFindings) {
							t.Fatalf("ambient parity\nRust: %+v, %+v\nGo: %+v, %+v", got, rustFindings, want, goFindings)
						}
					})
				}
			}
		})
	})
	t.Run("codex_agent_output_collisions", func(t *testing.T) {
		project, source := t.TempDir(), t.TempDir()
		write := func(root, path, data string) {
			t.Helper()
			file := filepath.Join(root, path)
			if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(file, []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		write(project, "agentpack.toml", "name = 'fixture'\n")
		write(source, ".claude-plugin/plugin.json", `{"name":"fixture"}`)
		write(source, "agents/ops/reviewer.md", "---\ndescription: Ops review\n---\nReview operations.\n")
		write(source, "agents/team/reviewer.md", "---\ndescription: Team review\n---\nReview changes.\n")
		key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:preflight-agent-collision")
		if err != nil {
			t.Fatal(err)
		}
		lock := lockfile.EmptyForProject(project)
		lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
		if err := lock.Save(project); err != nil {
			t.Fatal(err)
		}
		inspect := func(binary string) map[string][3]any {
			t.Helper()
			response := run(t, binary, []string{"--workspace", project, "preflight", "--target", "codex", "--json"})
			var report environment.Report
			if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
				t.Fatalf("%s: %+v: %v", binary, response, err)
			}
			records := map[string][3]any{}
			for _, record := range report.Artifacts {
				if strings.HasPrefix(record.ID, "local/fixture:agents/") {
					records[record.ID] = [3]any{record.Properties["additional_outputs"], record.Properties["overwritten_outputs"], record.Properties["overrides_outputs"]}
				}
			}
			return records
		}
		want, got := inspect(goHost), inspect(rust)
		toml := []any{"agents/reviewer.toml"}
		if len(want) != 2 || !reflect.DeepEqual(want["local/fixture:agents/ops/reviewer.md"][1], toml) || !reflect.DeepEqual(want["local/fixture:agents/team/reviewer.md"][2], toml) || !reflect.DeepEqual(got, want) {
			t.Fatalf("Codex additional outputs Rust %+v, Go %+v", got, want)
		}
	})
	t.Run("projected_hooks", func(t *testing.T) {
		for target, library := range harnessLibraries {
			if library == "" {
				t.Skipf("set candidate %s library", target)
			}
		}
		// Rendered commands contain the executable path, so compare both hosts at the same path.
		executable := filepath.Join(filepath.Dir(rust), "hook-preflight-host")
		runAtPath := func(t *testing.T, binary string, args []string) result {
			t.Helper()
			if err := os.Link(binary, executable); err != nil {
				t.Fatal(err)
			}
			defer os.Remove(executable)
			return run(t, executable, args)
		}
		opencode := filepath.Join(t.TempDir(), "opencode")
		if err := os.WriteFile(opencode, []byte("#!/bin/sh\nprintf '2.1.0\\n'\n"), 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("OPENCODE_PATH", opencode)
		project, source := t.TempDir(), t.TempDir()
		write := func(root, path, data string) {
			t.Helper()
			file := filepath.Join(root, path)
			if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(file, []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		// Go diagnoses unreadable JSON during discovery and validates the hook shape after selection.
		write(project, "agentpack.toml", "name = 'fixture'\n[modes.review]\nbase = 'all'\ndisable = ['.agents:hooks/hooks.json', 'package-path:local/fixture:hooks/truncated.json', 'package-path:local/fixture:hooks/invalid.json']\n"+
			"[modes.no-hook-sources]\nbase = 'all'\ndisable = ['package:local/fixture', 'package-path:local/cursor-only:hooks/hooks.json', '.agents:hooks/hooks.json']\n")
		write(project, ".agents/hooks/hooks.json", `{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"fixture-must-not-run"},{"type":"http","url":"http://127.0.0.1:1/hooks"},{"type":"fixture-unsupported"}]}],"UnknownEvent":[]}}`)
		write(project, ".agents/scripts/support.sh", "authored support bytes")
		write(project, ".agents/.agentpack-bundle-fixture/output", "generated overlay bytes")
		write(source, ".claude-plugin/plugin.json", `{"name":"fixture","hooks":["hooks/absent.json","../outside.json","/outside.json","hooks/truncated.json","hooks/invalid.json",{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"fixture-must-not-run"}]}]}]}`)
		write(source, "hooks/truncated.json", `{"hooks":`)
		write(source, "hooks/invalid.json", `{"hooks":{"PreToolUse":[{"hooks":[{"type":"command"}]}]}}`)
		write(source, "scripts/support.sh", "package support bytes")
		key, commit, cached, _, err := cache.CopyPackageDirToCache(source, "fixture:preflight-hooks")
		if err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink("scripts/support.sh", filepath.Join(cached, "support-alias")); err != nil {
			t.Fatal(err)
		}
		content, err := cache.TreeDigest(cached)
		if err != nil {
			t.Fatal(err)
		}
		definition := lockfile.EmptyForProject(project)
		definition.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
		cursorSource := t.TempDir()
		write(cursorSource, ".cursor-plugin/plugin.json", `{"name":"cursor-only","hooks":"hooks/hooks.json"}`)
		write(cursorSource, "hooks/hooks.json", `{"version":1,"hooks":{"beforeReadFile":[{"command":"fixture-must-not-run"}]}}`)
		key, commit, _, content, err = cache.CopyPackageDirToCache(cursorSource, "fixture:preflight-cursor-hooks")
		if err != nil {
			t.Fatal(err)
		}
		definition.Packages = append(definition.Packages, lockfile.Package{Module: "local/cursor-only", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "cursor-only", URL: cache.FileURL(cursorSource), Commit: commit, CacheKey: key, ContentHash: content})
		if err := definition.Save(project); err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			name  string
			args  []string
			count int
		}{
			{"claude", []string{"--agent", "claude"}, 4},
			{"all", nil, 24},
			{"without_authored", []string{"--target", "claude", "--mode", "review"}, 2},
			{"agy", []string{"--target", "agy"}, 4},
			{"cursor", []string{"--target", "cursor"}, 4},
			{"omp", []string{"--target", "omp"}, 4},
			{"opencode", []string{"--target", "opencode"}, 4},
			{"codex_seeded", []string{"--target", "codex"}, 6},
		} {
			t.Run(tc.name, func(t *testing.T) {
				if tc.name == "codex_seeded" {
					nativeHooks := filepath.Join(os.Getenv("HOME"), ".codex", "hooks.json")
					write(filepath.Dir(nativeHooks), filepath.Base(nativeHooks), `{"post-tool-use":[{"matcher":"shell_command","type":"command","command":"fixture-native-command","timeout":2}]}`)
					t.Cleanup(func() { _ = os.Remove(nativeHooks) })
					write(project, ".agents/codex/hooks.json", `{"hooks":{"PostToolUse":[{"matcher":"shell_command","hooks":[{"type":"command","command":"fixture-workspace-command","timeout":3}]}]}}`)
					fake := filepath.Join(t.TempDir(), "codex")
					if err := os.WriteFile(fake, []byte("#!/bin/sh\nexit 0\n"), 0700); err != nil {
						t.Fatal(err)
					}
					t.Setenv("CODEX_PATH", fake)
					launch := runAtPath(t, goHost, []string{"--workspace", project, "codex"})
					if launch.code != 0 {
						t.Fatalf("publish Go Codex generation: %+v", launch)
					}
				}
				inspect := func(binary string) (map[string]environment.ArtifactRecord, []environment.Finding) {
					t.Helper()
					command := append([]string{"--workspace", project, "preflight", "--json"}, tc.args...)
					response := runAtPath(t, binary, command)
					var report environment.Report
					if err := json.Unmarshal([]byte(response.stdout), &report); err != nil {
						t.Fatalf("%s: %+v: %v", binary, response, err)
					}
					records := map[string]environment.ArtifactRecord{}
					for _, record := range report.Artifacts {
						if record.Kind == "hook" || record.Kind == "hook_file" ||
							tc.name != "all" && record.ID == "settings:claude:agentpack-overlay" {
							records[record.ID] = record
						}
					}
					var diagnostics []environment.Finding
					for _, finding := range report.Findings {
						if strings.HasPrefix(finding.Code, "HOOK_") {
							diagnostics = append(diagnostics, finding)
						}
					}
					return records, diagnostics
				}
				want, wantDiagnostics := inspect(goHost)
				got, gotDiagnostics := inspect(rust)
				if tc.name != "all" && len(wantDiagnostics) == 0 {
					t.Fatal("Go did not project any hook diagnostics")
				}
				if !reflect.DeepEqual(gotDiagnostics, wantDiagnostics) {
					t.Errorf("hook diagnostics differ\nRust: %+v\nGo:   %+v", gotDiagnostics, wantDiagnostics)
				}
				hooks, files := 0, 0
				for _, record := range want {
					if record.Kind == "hook" {
						hooks++
					} else if record.Kind == "hook_file" {
						files++
						if strings.Contains(record.OutputPath, ".agentpack-bundle-fixture") {
							t.Fatalf("preflight included generated overlay state: %+v", record)
						}
						if strings.HasSuffix(record.OutputPath, "/support-alias") {
							t.Fatalf("preflight included a symlink in hook support: %+v", record)
						}
					}
				}
				if hooks != tc.count || files == 0 {
					t.Fatalf("Go projected %d hooks and %d files, want %d hooks and files", hooks, files, tc.count)
				}
				if len(got) != len(want) {
					t.Errorf("Rust projected %d hook artifacts, Go projected %d", len(got), len(want))
				}
				for id, expected := range want {
					if !reflect.DeepEqual(got[id], expected) {
						t.Errorf("%s: Rust %+v, Go %+v", id, got[id], expected)
					}
				}
			})
		}
		t.Run("launch_with_disabled_hook_sources", func(t *testing.T) {
			fake := filepath.Join(t.TempDir(), "claude")
			if err := os.WriteFile(fake, []byte(`#!/bin/sh
while [ "$#" -gt 1 ]; do
    if [ "$1" = --plugin-dir ] && [ -f "$2/hooks/hooks.json" ]; then exit 7; fi
    shift
done
printf 'launched without hooks\n'
`), 0700); err != nil {
				t.Fatal(err)
			}
			t.Setenv("CLAUDE_CODE_PATH", fake)
			for index, binary := range []string{goHost, rust} {
				staging := filepath.Join(root, fmt.Sprintf("no-hooks-%d", index))
				if err := os.Mkdir(staging, 0700); err != nil {
					t.Fatal(err)
				}
				t.Setenv("AGENTPACK_STAGING_ROOT", staging)
				launch := runAtPath(t, binary, []string{"--workspace", project, "--mode", "no-hook-sources", "claude"})
				if launch.code != 0 || !strings.Contains(launch.stdout, "launched without hooks") {
					t.Fatalf("%s could not launch with hooks disabled: %+v", binary, launch)
				}
			}
		})
	})
	t.Run("full_frozen_staging", func(t *testing.T) {
		if runtime.GOOS != "linux" && runtime.GOOS != "darwin" {
			t.Skip("requires Unix staging")
		}
		targets := map[string]string{
			"agy": "AGY", "claude": "CLAUDE", "codex": "CODEX", "cursor": "CURSOR",
			"grok": "GROK", "omp": "OMP", "opencode": "OPENCODE",
		}
		for _, suffix := range targets {
			if os.Getenv("AGENTPACK_RUST_"+suffix) == "" {
				t.Skip("set candidate libraries for all seven harnesses")
			}
		}
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("set the candidate DB library for cache restoration")
		}
		fixture := filepath.Join(root, "full-staging")
		if err := os.Mkdir(fixture, 0700); err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGENTPACK_DOT_AGENTS", "")
		workspaceSkill := filepath.Join(fixture, ".agents", "skills", "authored", "SKILL.md")
		if err := os.MkdirAll(filepath.Dir(workspaceSkill), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(workspaceSkill, []byte("---\nname: authored\ndescription: Tests staged authored skills\n---\nBody\n"), 0644); err != nil {
			t.Fatal(err)
		}
		for name, data := range map[string]string{
			"agentpack.toml": "name = \"staging\"\n[modes.review]\nbase = \"all\"\n[modes.legacy-content]\nbase = 'all'\n" +
				"[modes.include-skill]\nbase = 'none'\nenable = ['package:local/fixture']\n" +
				"[modes.exclude-skill]\nbase = 'all'\ndisable = ['package:local/fixture']\n" +
				"[modes.package-path-enable]\nbase = 'none'\nenable = ['package-path:local/fixture:SKILL.md']\ndisable = ['package:local/fixture']\n" +
				"[modes.package-path-tied]\nbase = 'all'\nenable = ['package-path:local/fixture:SKILL.md']\ndisable = ['package-path:local/fixture:SKILL.md']\n" +
				"[modes.include-authored]\nbase = 'none'\nenable = ['.agents: ./skills//authored/SKILL.md']\n" +
				"[modes.exclude-authored]\nbase = 'all'\ndisable = ['.agents:skills/authored/SKILL.md']\n" +
				"[modes.missing-input]\nbase = 'none'\nenable = ['.agents:skills/missing/SKILL.md']\n",
			"opencode-stub": "#!/bin/sh\nexit 1\n",
		} {
			if err := os.WriteFile(filepath.Join(fixture, name), []byte(data), 0700); err != nil {
				t.Fatal(err)
			}
		}
		t.Setenv("OPENCODE_PATH", filepath.Join(fixture, "opencode-stub"))
		source := t.TempDir()
		if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: Fixture\ndescription: Tests explicit staging\n---\nBody\n"), 0644); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(source, ".gitignore"), []byte(".gitignore\nexcluded.txt\n"), 0644); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(source, "excluded.txt"), []byte("not in the package\n"), 0644); err != nil {
			t.Fatal(err)
		}
		pluginSource := t.TempDir()
		for path, contents := range map[string]string{
			".claude-plugin/plugin.json":     "{\"name\":\"fixture-plugin\"}",
			"skills/fixture-plugin/SKILL.md": "---\nname: Fixture plugin\ndescription: Tests plugin skills\n---\nPlugin body\n",
			"agents/team/shared.md":          "---\ndescription: Check shared resources\n---\nReview shared resources.\n",
			"rules/shared.mdc":               "---\ndescription: Share resources\n---\nApply shared guidance.\n",
		} {
			path := filepath.Join(pluginSource, filepath.FromSlash(path))
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte(contents), 0644); err != nil {
				t.Fatal(err)
			}
		}
		args := []string{"--workspace", fixture, "--mode", "review", "--no-progress"}
		ruleSource := t.TempDir()
		for name, text := range map[string]string{
			".claude-plugin/plugin.json": "{\"name\":\"rule-fixture\"}",
			"rules/always.mdc":           "---\ndescription: All files\nalwaysApply: true\n---\n Always here. \n",
			"rules/scoped.mdc":           "---\nname: scoped-code\ndescription: Scope by path\nglobs:\n  - '**/*.go'\n  - 'scripts/*.sh'\n---\nRun the path checks.\n",
			".cursor/rules/optional.mdc": "---\ndescription: Optional guidance\n---\nCall when needed.\n",
		} {
			path := filepath.Join(ruleSource, filepath.FromSlash(name))
			if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, []byte(text), 0644); err != nil {
				t.Fatal(err)
			}
		}
		normalize := strings.NewReplacer(cache.FileURL(source), "file://$ROOT/source", cache.FileURL(pluginSource), "file://$ROOT/plugin-source", cache.FileURL(ruleSource), "file://$ROOT/rule-source", root, "$ROOT")
		var observations []cliRecording
		observeStage := func(args []string, result result, changedFile string) cliRecording {
			aliases := []string{source, "$ROOT/source"}
			if changedFile != "" {
				aliases = append(aliases, changedFile, "$STAGED_FILE")
			}
			step := observe(args, result, aliases...)
			lines := strings.Split(step.Stderr, "\n")
			for index, line := range lines {
				const timePrefixSize = len("2006/01/02 15:04:05 ")
				if strings.Index(line, "warning: local/plugin: codex stages ") == timePrefixSize {
					lines[index] = line[timePrefixSize:]
				}
			}
			step.Stderr = strings.Join(lines, "\n")
			return step
		}
		stageSnapshots := map[string]map[string]map[string]map[string]any{}
		mcpSnapshots := map[string]map[string]map[string]map[string]any{}
		mcpCode := map[string][]byte{}
		var goEject map[string]any
		wantOutput := map[string]string{}
		for _, candidate := range []struct{ name, executable string }{{"go", goHost}, {"rust", rust}} {
			setParityAgentpackHome(t, root, candidate.name+"-stage-home")
			staging := filepath.Join(root, candidate.name+"-staging-root")
			if err := os.Mkdir(staging, 0700); err != nil {
				t.Fatal(err)
			}
			t.Setenv("AGENTPACK_STAGING_ROOT", staging)
			key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:explicit-sync")
			if err != nil {
				t.Fatal(err)
			}
			definition := lockfile.EmptyForProject(fixture)
			pluginKey, pluginCommit, _, pluginDigest, err := cache.CopyPackageDirToCache(pluginSource, "fixture:explicit-plugin")
			if err != nil {
				t.Fatal(err)
			}
			definition.Packages = []lockfile.Package{
				{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content},
				{Module: "local/plugin", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "plugin", URL: cache.FileURL(pluginSource), Commit: pluginCommit, CacheKey: pluginKey, ContentHash: pluginDigest},
			}
			lock, err := definition.SaveBytes(fixture)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(paths.LockPath(fixture), lock, 0644); err != nil {
				t.Fatal(err)
			}
			missing := run(t, candidate.executable, []string{"--workspace", fixture, "--mode", "missing-input", "sync", "--dry-run"})
			if missing.code != 1 || missing.stdout != "" || !strings.Contains(missing.stderr, "unknown .agents selector target: skills/missing/SKILL.md") {
				t.Fatalf("%s dry run accepted a missing authored selector: %+v", candidate.name, missing)
			}
			if entries, err := os.ReadDir(staging); err != nil || len(entries) != 0 {
				t.Fatalf("%s dry run created staging: %v, %v", candidate.name, entries, err)
			}
			if candidate.name == "go" && goParityFixtureDir(t) != "" {
				index, err := indexdb.Open(false)
				if err != nil {
					t.Fatal(err)
				}
				if err := index.Close(); err != nil {
					t.Fatal(err)
				}
				indexPath, err := paths.CacheDBPath()
				if err != nil {
					t.Fatal(err)
				}
				data, err := os.ReadFile(indexPath)
				if err != nil {
					t.Fatal(err)
				}
				var compressed bytes.Buffer
				writer := gzip.NewWriter(&compressed)
				if _, err := writer.Write(data); err != nil {
					t.Fatal(err)
				}
				if err := writer.Close(); err != nil {
					t.Fatal(err)
				}
				recordGoParity(t, "cache-index.json", [][]byte{compressed.Bytes()})
				for i, pin := range definition.Packages {
					prefix := filepath.Join("cache", pin.CacheKey)
					recordGoParity(t, fmt.Sprintf("cache-%d.json", i), captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), prefix), prefix, strings.NewReplacer()))
				}
				for _, tree := range []struct{ file, path, prefix string }{
					{"workspace.json", fixture, "full-staging"},
					{"source.json", source, "source"},
					{"plugin-source.json", pluginSource, "plugin-source"},
					{"rule-source.json", ruleSource, "rule-source"},
				} {
					recordGoParity(t, tree.file, captureStagingReplayTree(t, tree.path, tree.prefix, normalize))
				}
			}
			homes, err := codex.ProjectHomes(fixture)
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = os.RemoveAll(homes) })
			cacheEntry, err := cache.EntryDir(key)
			if err != nil {
				t.Fatal(err)
			}
			for _, command := range [][]string{{"sync", "--dry-run"}, {"sync"}, {"sync", "--verify-only"}, {"sync", "--update-lock"}, {"sync", "--repair"}, {"env", "restore"}} {
				invocation := append(slices.Clone(args), command...)
				var changedFile string
				switch strings.Join(command, " ") {
				case "sync --verify-only":
					if err := os.RemoveAll(cacheEntry); err != nil {
						t.Fatal(err)
					}
				case "sync --update-lock":
					stage, err := paths.StagingRootForMode(fixture, "review")
					if err != nil {
						t.Fatal(err)
					}
					changedFile = filepath.Join(stage, "plugins", "agentpack-bundle", "skills", "fixture", "SKILL.md")
					replacement := changedFile + ".replacement"
					if err := os.WriteFile(replacement, []byte("changed staged skill\n"), 0600); err != nil {
						t.Fatal(err)
					}
					if err := os.Rename(replacement, changedFile); err != nil {
						t.Fatal(err)
					}
				case "sync --repair":
					if err := os.WriteFile(filepath.Join(cacheEntry, "SKILL.md"), []byte("modified cache"), 0644); err != nil {
						t.Fatal(err)
					}
					refused := run(t, candidate.executable, append(slices.Clone(args), "sync"))
					if candidate.name == "go" {
						observations = append(observations, observeStage(append(slices.Clone(args), "sync"), refused, ""))
					}
					actual, err := cache.TreeDigest(cacheEntry)
					if err != nil {
						t.Fatal(err)
					}
					if refused.code != 1 || !strings.Contains(refused.stderr, "  expected  "+content+"\n") || !strings.Contains(refused.stderr, "  actual    "+actual+"\n") || !strings.Contains(refused.stderr, "  cache     "+cacheEntry+"\n") {
						t.Fatalf("%s sync did not report intact cache digests and path: %+v", candidate.name, refused)
					}
				case "env restore":
					if err := os.RemoveAll(cacheEntry); err != nil {
						t.Fatal(err)
					}
				}
				// The repair and restore replays begin without a published generation.
				cold := slices.Equal(command, []string{"sync", "--repair"}) || slices.Equal(command, []string{"env", "restore"})
				if cold {
					coldStage, err := os.MkdirTemp(root, "recovery-")
					if err != nil {
						t.Fatal(err)
					}
					t.Setenv("AGENTPACK_STAGING_ROOT", coldStage)
				}
				got := run(t, candidate.executable, invocation)
				if got.code != 0 {
					t.Fatalf("%s %v failed: %+v", candidate.name, command, got)
				}
				if slices.Equal(command, []string{"sync"}) {
					stage, _, err := paths.StagingProjectDir(fixture)
					if err != nil {
						t.Fatal(err)
					}
					pointer := filepath.Join(stage, "modes", paths.ModePathComponent("review")+".current")
					before, err := os.ReadFile(pointer)
					if err != nil {
						t.Fatal(err)
					}
					if repeated := run(t, candidate.executable, invocation); repeated.code != 0 || repeated.stdout != got.stdout || repeated.stderr != "" {
						t.Fatalf("%s unchanged sync: %+v", candidate.name, repeated)
					}
					if after, err := os.ReadFile(pointer); err != nil || !bytes.Equal(before, after) {
						t.Fatalf("%s republished a clean generation: %q -> %q (%v)", candidate.name, before, after, err)
					}
				}
				if changedFile != "" {
					if !strings.Contains(got.stderr, "were replaced from the verified cache: modified "+changedFile) {
						t.Fatalf("%s did not report staged replacement: %+v", candidate.name, got)
					}
					stagingRoot, _, err := paths.StagingProjectDir(fixture)
					if err != nil {
						t.Fatal(err)
					}
					if err := paths.ReleaseStagingSelections(stagingRoot); err != nil {
						t.Fatal(err)
					}
				}
				key := strings.Join(command, " ")
				if candidate.name == "go" {
					wantOutput[key] = got.stdout
					observations = append(observations, observeStage(invocation, got, changedFile))
				} else if got.stdout != wantOutput[key] {
					t.Errorf("%q: Rust stdout %q, Go stdout %q", command, got.stdout, wantOutput[key])
				}
				if data, err := os.ReadFile(paths.LockPath(fixture)); err != nil || !bytes.Equal(data, lock) {
					t.Fatalf("%s %v changed lock: %q, %v", candidate.name, command, data, err)
				}
			}
			if restored, err := cache.TreeDigest(cacheEntry); err != nil || restored != content {
				t.Fatalf("%s restored cache digest %s, want %s: %v", candidate.name, restored, content, err)
			}
			if _, err := os.Lstat(filepath.Join(cacheEntry, "excluded.txt")); !os.IsNotExist(err) {
				t.Fatalf("%s restored a file ignored by Git: %v", candidate.name, err)
			}
			stage, err := paths.StagingRootForMode(fixture, "review")
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = paths.ReleaseStagingSelections(filepath.Dir(filepath.Dir(stage))) })
			syncedPath, err := paths.ProjectStateFile(fixture, "synced-"+paths.ModePathComponent("review")+".json")
			if err != nil {
				t.Fatal(err)
			}
			state, err := os.ReadFile(syncedPath)
			if err != nil {
				t.Fatal(err)
			}
			var synced struct{ Digest, Root string }
			if err := json.Unmarshal(state, &synced); err != nil || synced.Root != stage || !strings.HasPrefix(synced.Digest, "sha256:") {
				t.Fatalf("%s synced record does not name its full stage %q: %+v, %v", candidate.name, stage, synced, err)
			}
			if repeated := run(t, candidate.executable, append(slices.Clone(args), "sync")); repeated.code != 0 {
				t.Fatalf("%s unchanged sync failed: %+v", candidate.name, repeated)
			}
			pointer := filepath.Join(filepath.Dir(stage), paths.ModePathComponent("review")+".current")
			if current, err := os.ReadFile(pointer); err != nil || strings.TrimSpace(string(current)) != filepath.Base(stage) {
				t.Fatalf("%s replaced a verified unchanged generation %q with %q: %v", candidate.name, stage, current, err)
			}
			data, err := os.ReadFile(filepath.Join(stage, ".staged.json"))
			if err != nil {
				t.Fatal(err)
			}
			var inventory map[string]map[string]map[string]any
			if err := json.Unmarshal(data, &inventory); err != nil {
				t.Fatal(err)
			}
			if len(inventory) != len(targets) {
				t.Fatalf("%s published %d targets, want %d", candidate.name, len(inventory), len(targets))
			}
			if inventory["claude"]["skills/authored/SKILL.md"]["project"] != true {
				t.Fatalf("%s omitted the authored workspace skill", candidate.name)
			}
			for _, files := range inventory {
				for _, metadata := range files {
					delete(metadata, "mtime")
				}
			}
			for _, artifact := range []string{"skills/shared/SKILL.md", "skills/shared-rule/SKILL.md", "agents/shared.toml"} {
				if inventory["codex"][artifact] == nil {
					t.Fatalf("%s omitted generated Codex artifact %s", candidate.name, artifact)
				}
			}
			stageSnapshots[candidate.name] = inventory
			t.Run(candidate.name+"_legacy_content", func(t *testing.T) {
				legacy := bytes.Replace(lock, []byte("sha256-tree-v2:"), []byte("sha256-tree-v1:"), 1)
				if err := os.WriteFile(paths.LockPath(fixture), legacy, 0644); err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() {
					if err := os.WriteFile(paths.LockPath(fixture), lock, 0644); err != nil {
						t.Error(err)
					}
				})
				t.Setenv("AGENTPACK_REQUIRE_VERIFIED", "")
				args := []string{"--workspace", fixture, "--mode", "legacy-content", "--no-progress", "sync"}
				for _, flags := range [][]string{nil, {"--verify-only"}} {
					got := run(t, candidate.executable, append(slices.Clone(args), flags...))
					if got.code != 0 || !strings.Contains(got.stderr, "warning: pack.lock has v1 content hashes") {
						t.Fatalf("legacy content %v: %+v", flags, got)
					}
				}
				t.Setenv("AGENTPACK_REQUIRE_VERIFIED", "1")
				got := run(t, candidate.executable, args)
				if got.code != 1 || !strings.Contains(got.stderr, "AGENTPACK_REQUIRE_VERIFIED is set") {
					t.Fatalf("required content hashes: %+v", got)
				}
				if contents, err := os.ReadFile(paths.LockPath(fixture)); err != nil || !bytes.Equal(contents, legacy) {
					t.Fatalf("sync changed a legacy lock: %s (%v)", contents, err)
				}
			})
			if candidate.name == "go" {
				recordGoParity(t, "commands.json", observations)
				recordGoParity(t, "inventory.json", []any{inventory})
				contract := filepath.Join(t.TempDir(), "contract.json")
				data := []byte("{\"schema_version\":1,\"requirements\":[{\"id\":\"pack-skill\",\"selector\":{\"category\":\"skill\",\"name\":\"fixture\"},\"predicate\":\"present\"}]}")
				if err := os.WriteFile(contract, data, 0600); err != nil {
					t.Fatal(err)
				}
				inspect := append(slices.Clone(args), "preflight", "--target", "claude", "--contract", contract, "--json")
				inspectSkills := func(host string) map[string]environment.ArtifactRecord {
					t.Helper()
					result := run(t, host, inspect)
					var report environment.Report
					if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
						t.Fatalf("%s preflight: %+v (%v)", filepath.Base(host), result, err)
					}
					if len(report.ContractResults) != 1 || report.ContractResults[0].Result != "satisfied" {
						t.Fatalf("%s generated skill contract: %+v, result: %+v", filepath.Base(host), report.ContractResults, result)
					}
					out := map[string]environment.ArtifactRecord{}
					for _, item := range report.Artifacts {
						if item.Kind == "skill" || item.Kind == "plugin" {
							out[item.ID] = item
						}
					}
					return out
				}
				want, got := inspectSkills(goHost), inspectSkills(rust)
				recordGoParity(t, "artifacts.json", []any{want})
				if len(want) < 4 || !reflect.DeepEqual(got, want) {
					t.Fatalf("Claude artifact plan differs: Rust %+v, Go %+v", got, want)
				}
			}
			config := filepath.Join(fixture, "opencode.json")
			inspect := append(slices.Clone(args), "preflight", "--json")
			for _, stale := range []bool{false, true} {
				if stale {
					if err := os.WriteFile(config, []byte("{\"instructions\": []}\n"), 0644); err != nil {
						t.Fatal(err)
					}
				}
				for _, inspector := range []string{goHost, rust} {
					result := run(t, inspector, inspect)
					var report struct {
						Findings []struct{ Code string }
					}
					if err := json.Unmarshal([]byte(result.stdout), &report); err != nil {
						t.Fatalf("%s preflight: %+v (%v)", candidate.name, result, err)
					}
					want := []string{}
					if stale {
						want = []string{"STAGING_INPUTS_STALE"}
					}
					got := []string{}
					for _, finding := range report.Findings {
						if strings.HasPrefix(finding.Code, "STAGING_") {
							got = append(got, finding.Code)
						}
					}
					if !slices.Equal(got, want) {
						t.Fatalf("%s generation inspected with %s, stale=%t: got %v, want %v", candidate.name, filepath.Base(inspector), stale, got, want)
					}
				}
			}
			if err := os.Remove(config); err != nil {
				t.Fatal(err)
			}
			original, err := os.ReadFile(workspaceSkill)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(workspaceSkill, append(bytes.Clone(original), []byte("Edited through the source hard link.\n")...), 0644); err != nil {
				t.Fatal(err)
			}
			if result := run(t, candidate.executable, append(slices.Clone(args), "sync", "--verify-only")); result.code != 0 {
				t.Fatalf("%s reported staged drift for an edited project hard link: %+v", candidate.name, result)
			}
			if err := os.WriteFile(workspaceSkill, original, 0644); err != nil {
				t.Fatal(err)
			}
			relative := filepath.Join("plugins", "agentpack-bundle", "skills", "fixture", "SKILL.md")
			stagedSkill := filepath.Join(stage, relative)
			originalStage, err := os.ReadFile(stagedSkill)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(stagedSkill, append(bytes.Clone(originalStage), byte('!')), 0644); err != nil {
				t.Fatal(err)
			}
			rebuilt := run(t, candidate.executable, append(slices.Clone(args), "sync"))
			if rebuilt.code != 0 || !strings.Contains(rebuilt.stderr, "1 staged file(s) changed since the last sync and were replaced from the verified cache: modified "+stagedSkill) {
				t.Fatalf("%s did not report the replaced staged skill: %+v", candidate.name, rebuilt)
			}
			if err := paths.ReleaseStagingSelections(filepath.Dir(filepath.Dir(stage))); err != nil {
				t.Fatal(err)
			}
			fresh, err := paths.StagingRootForMode(fixture, "review")
			if err != nil {
				t.Fatal(err)
			}
			if repaired, err := os.ReadFile(filepath.Join(fresh, relative)); err != nil || fresh == stage || !bytes.Equal(repaired, originalStage) {
				t.Fatalf("%s did not publish the verified replacement: %q, %v", candidate.name, repaired, err)
			}
			for _, selected := range []struct {
				name, present, absent string
			}{
				{"include-skill", "fixture", "fixture-plugin"},
				{"exclude-skill", "fixture-plugin", "fixture"},
				{"package-path-enable", "fixture", "fixture-plugin"},
				{"package-path-tied", "fixture-plugin", "fixture"},
			} {
				if result := run(t, candidate.executable, []string{"--workspace", fixture, "--mode", selected.name, "--no-progress", "sync"}); result.code != 0 {
					t.Fatalf("%s %s: %+v", candidate.name, selected.name, result)
				}
				stage, err := paths.StagingRootForMode(fixture, selected.name)
				if err != nil {
					t.Fatal(err)
				}
				data, err := os.ReadFile(filepath.Join(stage, ".staged.json"))
				if err != nil {
					t.Fatal(err)
				}
				var inventory map[string]map[string]json.RawMessage
				if err := json.Unmarshal(data, &inventory); err != nil {
					t.Fatal(err)
				}
				for target := range targets {
					files := inventory[target]
					if files["skills/"+selected.present+"/SKILL.md"] == nil || files["skills/"+selected.absent+"/SKILL.md"] != nil {
						t.Fatalf("%s %s selected wrong skills for %s: %v", candidate.name, selected.name, target, files)
					}
				}
			}
			for _, mode := range []string{"include-authored", "exclude-authored"} {
				if result := run(t, candidate.executable, []string{"--workspace", fixture, "--mode", mode, "--no-progress", "sync"}); result.code != 0 {
					t.Fatalf("%s %s: %+v", candidate.name, mode, result)
				}
				stage, err := paths.StagingRootForMode(fixture, mode)
				if err != nil {
					t.Fatal(err)
				}
				path := filepath.Join(stage, "plugins", "agentpack-bundle", "skills", "authored", "SKILL.md")
				if mode == "include-authored" {
					linked, err := os.Stat(path)
					source, sourceErr := os.Stat(workspaceSkill)
					if err != nil || sourceErr != nil || !os.SameFile(source, linked) {
						t.Fatalf("%s %s did not link the selected skill: %v, %v", candidate.name, mode, err, sourceErr)
					}
				} else if _, err := os.Stat(path); !os.IsNotExist(err) {
					t.Fatalf("%s %s staged the excluded skill: %v", candidate.name, mode, err)
				}
			}
			priorManifest, err := os.ReadFile(paths.ManifestPath(fixture))
			if err != nil {
				t.Fatal(err)
			}
			const commandMCP = "\n[modes.mcp-review]\nbase = 'all'\nenable = ['mcp:ignored']\ndisable = ['mcp:ignored']\n" +
				"[mcp.servers.fixture]\ncommand = 'tool'\nargs = ['<value>']\nenv = { EXAMPLE = '<fixture>' }\ncwd = '/fixture'\n" +
				"[mcp.servers.pinned]\ncommand = 'npx'\nargs = ['--yes', '@fixture/server@latest', '--stdio']\n" +
				"[mcp.servers.ignored]\ncommand = 'unselected-tool'\n"
			const remoteMCP = "[mcp.servers.remote]\nurl = 'http://127.0.0.1:1/sse'\ntype = 'sse'\nheaders = { 'X-Fixture' = '<fixture>' }\n" +
				"[mcp.servers.oauth]\nurl = 'http://127.0.0.1:1/mcp'\noauth = { client_id = 'fixture-client', scopes = ['read', 'write'], callback_port = 1222 }\n"
			if err := os.WriteFile(paths.ManifestPath(fixture), append(bytes.Clone(priorManifest), (commandMCP+remoteMCP)...), 0700); err != nil {
				t.Fatal(err)
			}
			project, err := manifest.Load(fixture)
			if err != nil {
				t.Fatal(err)
			}
			definition.MCPServers = []mcp.LockedServer{mcp.Describe("fixture", mcp.Entry{
				Source: mcp.Manifest,
				Server: project.MCP.Servers["fixture"],
			})}
			pin := mcp.Describe("pinned", mcp.Entry{Source: mcp.Manifest, Server: project.MCP.Servers["pinned"]})
			pin.Status, pin.Version = mcp.Pinned, "1.2.3"
			definition.MCPServers = append(definition.MCPServers, pin)
			if err := definition.Save(fixture); err != nil {
				t.Fatal(err)
			}
			if candidate.name == "go" && goParityFixtureDir(t) != "" {
				files := []string{}
				for _, name := range []string{"agentpack.toml", "pack.lock"} {
					data, err := os.ReadFile(filepath.Join(fixture, name))
					if err != nil {
						t.Fatal(err)
					}
					files = append(files, normalize.Replace(string(data)))
				}
				recordGoParity(t, "mcp-inputs.json", files)
			}
			mcpArgs := []string{"--workspace", fixture, "--mode", "mcp-review", "--no-progress"}
			for _, command := range [][]string{{"sync"}, {"sync", "--verify-only"}, {"env", "restore"}} {
				if result := run(t, candidate.executable, append(slices.Clone(mcpArgs), command...)); result.code != 0 {
					t.Fatalf("%s command MCP %v: %+v", candidate.name, command, result)
				}
			}
			mcpStage, err := paths.StagingRootForMode(fixture, "mcp-review")
			if err != nil {
				t.Fatal(err)
			}
			data, err = os.ReadFile(filepath.Join(mcpStage, ".staged.json"))
			if err != nil {
				t.Fatal(err)
			}
			var mcpInventory map[string]map[string]map[string]any
			if err := json.Unmarshal(data, &mcpInventory); err != nil {
				t.Fatal(err)
			}
			for _, files := range mcpInventory {
				for _, metadata := range files {
					delete(metadata, "mtime")
				}
			}
			mcpSnapshots[candidate.name] = mcpInventory
			mcpCode[candidate.name], err = os.ReadFile(filepath.Join(mcpStage, "plugins", "agentpack-bundle", "mcp-code-servers.json"))
			if err != nil {
				t.Fatal(err)
			}
			if candidate.name == "go" {
				recordGoParity(t, "mcp-inventory.json", []any{mcpInventory})
				recordGoParity(t, "mcp-code.json", []string{string(mcpCode[candidate.name])})
			}
			var codeTargets map[string]map[string]json.RawMessage
			if err := json.Unmarshal(mcpCode[candidate.name], &codeTargets); err != nil {
				t.Fatal(err)
			}
			for target := range targets {
				servers := codeTargets[target]
				if len(servers) != 3 || servers["fixture"] == nil || servers["pinned"] == nil || servers["remote"] == nil {
					t.Fatalf("%s selected the wrong code-mode MCP servers for %s: %v", candidate.name, target, servers)
				}
				var pin struct{ Args []string }
				if err := json.Unmarshal(servers["pinned"], &pin); err != nil {
					t.Fatal(err)
				}
				if want := []string{"--yes", "@fixture/server@1.2.3", "--stdio"}; !slices.Equal(pin.Args, want) {
					t.Fatalf("%s %s pinned args %q, want %q", candidate.name, target, pin.Args, want)
				}
			}
			t.Run(candidate.name+"_mcp_mode_gate", func(t *testing.T) {
				const modes = "\n[modes.mcp-authored]\nbase = 'none'\nenable = ['mcp:fixture', 'mcp:authored-oauth', '.agents:mcp.json']\n" +
					"[modes.mcp-manifest-only]\nbase = 'none'\nenable = ['mcp:fixture']\n" +
					"[modes.mcp-missing]\nenable = ['mcp:absent']\n"
				if err := os.WriteFile(paths.ManifestPath(fixture), append(bytes.Clone(priorManifest), (commandMCP+modes)...), 0600); err != nil {
					t.Fatal(err)
				}
				file := filepath.Join(fixture, ".agents", "mcp.json")
				const authoredMCP = "{ // authored servers\n\"mcpServers\":{\"fixture\":{\"command\":\"authored-tool\"},\"authored-oauth\":{\"url\":\"http://127.0.0.1:1/mcp\",\"auth\":{\"CLIENT_ID\":\"fixture-client\",\"scopes\":\"read write\"}},},}"
				if err := os.WriteFile(file, []byte(authoredMCP), 0600); err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = os.Remove(file) })
				for mode, command := range map[string]string{"mcp-authored": "authored-tool", "mcp-manifest-only": "tool"} {
					if got := run(t, candidate.executable, []string{"--workspace", fixture, "--mode", mode, "--no-progress", "sync"}); got.code != 0 {
						t.Fatalf("%s: %+v", mode, got)
					}
					stage, err := paths.StagingRootForMode(fixture, mode)
					if err != nil {
						t.Fatal(err)
					}
					data, err := os.ReadFile(filepath.Join(stage, "plugins", "agentpack-bundle", "mcp-code-servers.json"))
					if err != nil {
						t.Fatal(err)
					}
					var servers map[string]map[string]struct{ Command string }
					if err := json.Unmarshal(data, &servers); err != nil || len(servers["claude"]) != 1 || servers["claude"]["fixture"].Command != command {
						t.Fatalf("%s selected the wrong server: %s (%v)", mode, data, err)
					}
					if mode == "mcp-authored" {
						data, err := os.ReadFile(filepath.Join(stage, "plugins", "agentpack-bundle", ".mcp.json"))
						var native map[string]map[string]struct{ OAuth struct{ ClientID string } }
						if err != nil || json.Unmarshal(data, &native) != nil || native["mcpServers"]["authored-oauth"].OAuth.ClientID != "fixture-client" {
							t.Fatalf("authored OAuth client: %s (%v)", data, err)
						}
					}
				}
				for _, flags := range [][]string{nil, {"--dry-run"}, {"--verify-only"}} {
					args := append([]string{"--workspace", fixture, "--mode", "mcp-missing", "--no-progress", "sync"}, flags...)
					got := run(t, candidate.executable, args)
					if got.code != 1 || got.stdout != "" || !strings.Contains(got.stderr, "unknown MCP selector target: absent") {
						t.Fatalf("unknown MCP selector %v: %+v", flags, got)
					}
				}
			})
			if err := os.WriteFile(paths.ManifestPath(fixture), append(bytes.Clone(priorManifest), commandMCP...), 0700); err != nil {
				t.Fatal(err)
			}
			ruleKey, ruleCommit, _, ruleDigest, err := cache.CopyPackageDirToCache(ruleSource, "fixture:rules")
			if err != nil {
				t.Fatal(err)
			}
			definition.Packages = append(definition.Packages, lockfile.Package{
				Module: "local/rules", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "rules", URL: cache.FileURL(ruleSource),
				Commit: ruleCommit, CacheKey: ruleKey, ContentHash: ruleDigest,
			})
			if err := definition.Save(fixture); err != nil {
				t.Fatal(err)
			}
			if candidate.name == "go" && goParityFixtureDir(t) != "" {
				files := []string{}
				for _, name := range []string{"agentpack.toml", "pack.lock"} {
					data, err := os.ReadFile(filepath.Join(fixture, name))
					if err != nil {
						t.Fatal(err)
					}
					files = append(files, normalize.Replace(string(data)))
				}
				prefix := filepath.Join("cache", ruleKey)
				recordGoParity(t, "cache-2.json", captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), prefix), prefix, strings.NewReplacer()))
				recordGoParity(t, "eject-inputs.json", files)
			}
			for attempt := 1; attempt <= 2; attempt++ {
				result := run(t, candidate.executable, append(slices.Clone(mcpArgs), "eject"))
				if result.code != 0 || !strings.Contains(result.stdout, "Ejected mode mcp-review for [claude cursor codex agy]") {
					t.Fatalf("%s eject attempt %d: %+v", candidate.name, attempt, result)
				}
			}
			projection := map[string]any{}
			for name, want := range map[string]string{
				".claude/rules/always.md":          "Always here.\n",
				".claude/rules/scoped-code.md":     "---\npaths:\n  - \"**/*.go\"\n  - \"scripts/*.sh\"\n---\n\nRun the path checks.\n",
				".claude/skills/optional/SKILL.md": "---\nname: optional\ndescription: Optional guidance\n---\n\nCall when needed.\n",
			} {
				data, err := os.ReadFile(filepath.Join(fixture, name))
				if err != nil || string(data) != want {
					t.Fatalf("%s eject %s: got %q, want %q (%v)", candidate.name, name, data, want, err)
				}
				projection[name] = string(data)
			}
			if _, err := os.Stat(filepath.Join(fixture, ".claude/rules/optional.md")); !errors.Is(err, os.ErrNotExist) {
				t.Fatalf("%s wrote description-only rule: %v", candidate.name, err)
			}
			for _, name := range []string{
				".claude/skills/fixture/SKILL.md", ".cursor/skills/fixture/SKILL.md", ".agents/skills/fixture/SKILL.md",
				".agents/plugins/agentpack-bundle/skills/fixture/SKILL.md", ".mcp.json", ".claude/settings.json", ".cursor/mcp.json", ".codex/config.toml",
				".cursor/rules/scoped.mdc", ".agents/skills/scoped/SKILL.md", ".agents/plugins/agentpack-bundle/rules/scoped.md",
			} {
				contents, err := os.ReadFile(filepath.Join(fixture, name))
				if err != nil {
					t.Fatalf("%s eject did not write %s: %v", candidate.name, name, err)
				}
				switch filepath.Ext(name) {
				case ".json":
					var value any
					if err := json.Unmarshal(contents, &value); err != nil {
						t.Fatal(err)
					}
					projection[name] = value
				case ".toml":
					var value map[string]any
					if err := toml.Unmarshal(contents, &value); err != nil {
						t.Fatal(err)
					}
					projection[name] = value
				default:
					projection[name] = string(contents)
				}
			}
			if candidate.name == "go" {
				goEject = projection
				if goParityFixtureDir(t) != "" {
					recordGoParity(t, "eject-projection.json", []any{projection})
					recordGoParity(t, "go-eject-tree.json", captureStagingReplayTree(t, fixture, "full-staging", normalize))
				}
			} else if !reflect.DeepEqual(projection, goEject) {
				t.Errorf("Rust eject %v; Go eject %v", projection, goEject)
			}
			remover := rust
			if candidate.name == "rust" {
				remover = goHost
			}
			if result := run(t, remover, append(slices.Clone(mcpArgs), "eject", "--remove")); result.code != 0 {
				t.Fatalf("removing %s eject with %s: %+v", candidate.name, filepath.Base(remover), result)
			}
			for name := range projection {
				if _, err := os.Stat(filepath.Join(fixture, name)); !os.IsNotExist(err) {
					t.Fatalf("%s eject removal left %s: %v", candidate.name, name, err)
				}
			}
			if err := os.WriteFile(paths.ManifestPath(fixture), priorManifest, 0700); err != nil {
				t.Fatal(err)
			}
		}
		if !reflect.DeepEqual(stageSnapshots["rust"], stageSnapshots["go"]) {
			t.Errorf("Rust staged inventory %v; Go staged inventory %v", stageSnapshots["rust"], stageSnapshots["go"])
		}
		if !reflect.DeepEqual(mcpSnapshots["rust"], mcpSnapshots["go"]) || !bytes.Equal(mcpCode["rust"], mcpCode["go"]) {
			t.Errorf("Rust MCP inventory %v, code-mode %s; Go MCP inventory %v, code-mode %s", mcpSnapshots["rust"], mcpCode["rust"], mcpSnapshots["go"], mcpCode["go"])
		}
		pathSource := filepath.Join(fixture, "path-skill")
		if err := os.Mkdir(pathSource, 0700); err != nil {
			t.Fatal(err)
		}
		copyParityFile(t, filepath.Join(source, "SKILL.md"), filepath.Join(pathSource, "SKILL.md"), 0644)
		extraSource := filepath.Join(fixture, "extra-skill")
		if err := os.Mkdir(extraSource, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(extraSource, "SKILL.md"), []byte("---\nname: extra\ndescription: New manifest dependency\n---\n"), 0644); err != nil {
			t.Fatal(err)
		}
		var firstLock []byte
		var goVerify result
		for _, candidate := range []struct{ name, executable string }{{"go", goHost}, {"rust", rust}} {
			t.Run(candidate.name+"_manifest_repair", func(t *testing.T) {
				setParityAgentpackHome(t, root, candidate.name+"-manifest-repair-home")
				staging := filepath.Join(root, candidate.name+"-manifest-repair-stage")
				if err := os.Mkdir(staging, 0700); err != nil {
					t.Fatal(err)
				}
				t.Setenv("AGENTPACK_STAGING_ROOT", staging)
				manifest := "name = 'repair'\n[dependencies]\nfixture = { path = 'path-skill' }\n"
				if err := os.WriteFile(paths.ManifestPath(fixture), []byte(manifest), 0600); err != nil {
					t.Fatal(err)
				}
				if err := os.Remove(paths.LockPath(fixture)); err != nil && !errors.Is(err, os.ErrNotExist) {
					t.Fatal(err)
				}
				args := []string{"--workspace", fixture, "--no-progress", "sync"}
				homes, err := codex.ProjectHomes(fixture)
				if err != nil {
					t.Fatal(err)
				}
				t.Cleanup(func() { _ = os.RemoveAll(homes) })
				if got := run(t, candidate.executable, args); got.code != 0 {
					t.Fatalf("initial sync: %+v", got)
				}
				data, err := os.ReadFile(paths.LockPath(fixture))
				if err != nil {
					t.Fatal(err)
				}
				if firstLock == nil {
					firstLock = data
					recordGoParity(t, "repair-lock.json", []string{normalize.Replace(string(data))})
				} else if !bytes.Equal(firstLock, data) {
					t.Fatalf("resolved lock differs from Go\nRust: %s\nGo: %s", data, firstLock)
				}
				if err := os.Remove(paths.LockPath(fixture)); err != nil {
					t.Fatal(err)
				}
				verify := append(slices.Clone(args), "--verify-only")
				verified := run(t, candidate.executable, verify)
				if verified != (result{stdout: "Staging checks passed\n"}) {
					t.Fatalf("verify-only did not resolve the missing lock: %+v", verified)
				}
				if rebuilt, err := os.ReadFile(paths.LockPath(fixture)); err != nil || !bytes.Equal(rebuilt, data) {
					t.Fatalf("verify-only produced a different lock: %s, %v", rebuilt, err)
				}
				lock, err := lockfile.Load(fixture)
				if err != nil || len(lock.Packages) != 1 {
					t.Fatalf("unexpected lock for manifest dependency: %+v %v", lock, err)
				}
				entry, err := cache.EntryDir(lock.Packages[0].CacheKey)
				if err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(filepath.Join(entry, "SKILL.md"), []byte("modified cache"), 0644); err != nil {
					t.Fatal(err)
				}
				if candidate.name == "rust" {
					if got := run(t, candidate.executable, args); got.code == 0 {
						t.Fatal("sync accepted a corrupted manifest dependency")
					}
				}
				if got := run(t, candidate.executable, append(slices.Clone(args), "--repair")); got.code != 0 {
					t.Fatalf("repair of manifest dependency: %+v", got)
				}
				if got, err := cache.TreeDigest(entry); err != nil || got != lock.Packages[0].ContentHash {
					t.Fatalf("incorrect repaired digest: %s %v", got, err)
				}
				if got, err := os.ReadFile(paths.LockPath(fixture)); err != nil || !bytes.Equal(got, data) {
					t.Fatalf("repair changed pins: %s %v", got, err)
				}
				t.Run("verify_new_dependency", func(t *testing.T) {
					before, err := paths.StagingRootForMode(fixture, "default")
					if err != nil {
						t.Fatal(err)
					}
					current := filepath.Join(filepath.Dir(before), "default.current")
					published, err := os.ReadFile(current)
					if err != nil || strings.TrimSpace(string(published)) != filepath.Base(before) {
						t.Fatalf("unexpected current generation for %q: %q (%v)", before, published, err)
					}
					if err := os.WriteFile(paths.ManifestPath(fixture), []byte(manifest+"extra = { path = 'extra-skill' }\n"), 0600); err != nil {
						t.Fatal(err)
					}
					got := run(t, candidate.executable, verify)
					if got.code != 1 || got.stdout != "" || !strings.Contains(strings.ToLower(got.stderr), "claude staging missing skill skill.md") || !strings.Contains(got.stderr, "pack.lock: added extra at commit") {
						t.Fatalf("verify-only accepted a missing skill from the refreshed lock: %+v", got)
					}
					if after, err := os.ReadFile(current); err != nil || !bytes.Equal(published, after) {
						t.Fatalf("verify-only published new staging: %q -> %q (%v)", published, after, err)
					}
					const diagnostic = "Claude staging missing skill SKILL.md"
					missing := filepath.Join(before, "plugins", "agentpack-bundle", "skills", "extra", "SKILL.md")
					prefix, wrappedPath, found := strings.Cut(got.stderr, diagnostic)
					if !found || strings.Join(strings.Fields(wrappedPath), "") != strings.Join(strings.Fields(missing), "")+"." {
						t.Fatalf("expected the missing staged file %q: %+v", missing, got)
					}
					got.stderr = strings.Join(strings.Fields(prefix+diagnostic+" $STAGED_FILE."), " ")
					if candidate.name == "go" {
						goVerify = got
						command := verify[len(verify)-2:]
						recordGoParity(t, "commands.json", []cliRecording{observe(command, verified), observe(command, goVerify)})
					} else {
						compare(t, verify, got, goVerify)
					}
				})
				stage, _, err := paths.StagingProjectDir(fixture)
				if err == nil {
					if err := paths.ReleaseStagingSelections(stage); err != nil {
						t.Error(err)
					}
				}
			})
		}
	})
	t.Run("external_environments", func(t *testing.T) {
		home := filepath.Join(root, "portable-home")
		setParityAgentpackHome(t, root, "portable-home")
		bundle := filepath.Join(root, "portable.bundle")
		external := filepath.Join(root, "external-definition")
		matrix := [][]string{
			{"env", "list"},
			{"env", "status"},
			{"env", "restore", "extra-argument"},
			{"env", "init", "--name", "Portable fixture"},
			{"env", "init", "--dir", external, "--from", workspace},
			{"env", "use", "Portable fixture", "--project", workspace},
			{"env", "status"},
			{"list"},
			{"env", "unuse"},
			{"env", "bind", "portable-fixture", "--project", workspace},
			{"list", "--env", "portable-fixture"},
			{"env", "export", bundle, "--from", "portable-fixture"},
			{"env", "import", bundle, "--name", "imported"},
			{"env", "list"},
			{"env", "unuse"},
		}
		if goParityFixtureDir(t) != "" {
			recordGoParity(t, "files.json", captureStagingReplayTree(t, workspace, "project", strings.NewReplacer(root, "$ROOT")))
		}
		var want []result
		var observations []cliRecording
		for _, args := range matrix {
			outcome := run(t, goHost, args)
			want = append(want, outcome)
			observations = append(observations, observe(args, outcome))
		}
		recordGoParity(t, "commands.json", observations)
		read := func(name string) []byte {
			data, err := os.ReadFile(filepath.Join(home, "environments", "imported", name))
			if err != nil {
				t.Fatal(err)
			}
			return data
		}
		manifest, lock := read("agentpack.toml"), read("pack.lock")
		if goParityFixtureDir(t) != "" {
			bytes, err := os.ReadFile(bundle)
			if err != nil {
				t.Fatal(err)
			}
			recordGoParity(t, "bundle.json", []string{base64.StdEncoding.EncodeToString(bytes), string(manifest), string(lock)})
		}
		assertExternal := func(t *testing.T) {
			t.Helper()
			for _, name := range []string{"agentpack.toml", "pack.lock"} {
				want, err := os.ReadFile(filepath.Join(workspace, name))
				if err != nil {
					t.Fatal(err)
				}
				got, err := os.ReadFile(filepath.Join(external, name))
				if err != nil || !bytes.Equal(got, want) {
					t.Fatalf("env init --from changed %s: %v", name, err)
				}
			}
		}
		assertExternal(t)
		if err := os.RemoveAll(home); err != nil {
			t.Fatal(err)
		}
		if err := os.RemoveAll(external); err != nil {
			t.Fatal(err)
		}
		setParityAgentpackHome(t, root, "portable-home")
		goBundle := bundle + ".go"
		if err := os.Rename(bundle, goBundle); err != nil {
			t.Fatal(err)
		}
		for i, args := range matrix {
			compare(t, args, run(t, rust, args), want[i])
		}
		assertExternal(t)
		if !bytes.Equal(manifest, read("agentpack.toml")) || !bytes.Equal(lock, read("pack.lock")) {
			t.Fatal("bundle round trip changed project definition bytes")
		}
		if got := run(t, rust, []string{"env", "import", goBundle, "--dir", filepath.Join(root, "rust-reads-go")}); got.code != 0 {
			t.Fatalf("Rust reading Go bundle: %+v", got)
		}
		if got := run(t, goHost, []string{"env", "import", bundle, "--dir", filepath.Join(root, "go-reads-rust")}); got.code != 0 {
			t.Fatalf("Go reading Rust bundle: %+v", got)
		}
	})
	t.Run("reconcile_skills", func(t *testing.T) {
		setParityAgentpackHome(t, root, "extra-home")
		path := filepath.Join(workspace, ".agents", "skills", "fixture")
		if err := os.MkdirAll(path, 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(path, "SKILL.md"), []byte("---\nname: fixture\n---\n"), 0600); err != nil {
			t.Fatal(err)
		}
		dst := filepath.Join(workspace, ".claude", "skills", "fixture", "SKILL.md")
		dry := []string{"extra", "sync-claude", "--dry-run"}
		dryGo := run(t, goHost, dry)
		compare(t, dry, run(t, rust, dry), dryGo)
		if _, err := os.Lstat(dst); !os.IsNotExist(err) {
			t.Fatalf("dry run wrote %s: %v", dst, err)
		}
		args := []string{"extra", "sync-claude"}
		want := run(t, goHost, args)
		wantFile, err := os.ReadFile(dst)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.RemoveAll(filepath.Dir(dst)); err != nil {
			t.Fatal(err)
		}
		compare(t, args, run(t, rust, args), want)
		gotFile, err := os.ReadFile(dst)
		if err != nil || !bytes.Equal(gotFile, wantFile) {
			t.Fatalf("Rust skill copy differs: %v", err)
		}
		again := run(t, goHost, args)
		compare(t, args, run(t, rust, args), again)
		recordGoParity(t, "commands.json", []cliRecording{observe(dry, dryGo), observe(args, want), observe(args, again)})
		recordGoParity(t, "skill.json", []string{string(wantFile)})
	})
	t.Run("receipts", func(t *testing.T) {
		setParityAgentpackHome(t, root, "receipt-home")
		left, right := filepath.Join(root, "left.json"), filepath.Join(root, "right.json")
		for i, path := range []string{left, right} {
			body := fmt.Sprintf("{\"schema_version\":1,\"phase\":\"probe\",\"receipt_id\":\"fixture-%d\",\"source_id\":\"site\",\"lock_digest\":\"lock\",\"workspace_digest\":\"work\",\"generation_id\":\"generation\",\"mode\":\"default\",\"policy_digest\":\"policy\",\"target\":{\"adapter\":\"codex\",\"adapter_revision\":\"1\",\"executable_identity\":\"digest\",\"capability_revision\":\"1\",\"native_version\":\"codex 1.2.3\"},\"created_at\":\"2025-01-02T03:04:05Z\",\"properties\":[{\"property\":\"present\",\"category\":\"skills\",\"scope\":\"native_catalog\",\"artifact_id\":\"/private/fixture\",\"value\":%t,\"evidence\":\"observed\",\"method\":\"fixture\"}],\"termination\":{\"status\":\"completed\",\"native_exit_code\":0},\"overall_status\":\"ready\"}", i, i == 0)
			if err := os.WriteFile(path, []byte(body), 0600); err != nil {
				t.Fatal(err)
			}
		}
		var observations []cliRecording
		for _, args := range [][]string{{"config", "compare", left, right}, {"config", "compare", "--json", left, right}, {"config", "compare", "latest", right}, {"support", "export", left}} {
			want := run(t, goHost, args)
			observations = append(observations, observe(args, want))
			compare(t, args, run(t, rust, args), want)
		}
		recordGoParity(t, "commands.json", observations)
		if goParityFixtureDir(t) != "" {
			var inputs [][]byte
			for _, p := range []string{left, right} {
				data, err := os.ReadFile(p)
				if err != nil {
					t.Fatal(err)
				}
				inputs = append(inputs, data)
			}
			recordGoParity(t, "inputs.json", []string{string(inputs[0]), string(inputs[1])})
		}
		output := filepath.Join(root, "capsules", "capsule.json")
		args := []string{"support", "export", left, "--output", output}
		want := run(t, goHost, args)
		if want.code != 0 {
			t.Fatalf("Go support export: %+v", want)
		}
		if err := os.RemoveAll(filepath.Dir(output)); err != nil {
			t.Fatal(err)
		}
		compare(t, args, run(t, rust, args), want)
		if runtime.GOOS != "windows" {
			info, err := os.Stat(output)
			if err != nil {
				t.Fatal(err)
			}
			if info.Mode().Perm() != 0600 {
				t.Fatalf("capsule permissions: %o", info.Mode().Perm())
			}
		}
		args = append(args, "--json")
		capsule := func(got result) string {
			if got.code != 0 {
				t.Fatalf("support export: %+v", got)
			}
			var value, stdout map[string]any
			data, err := os.ReadFile(output)
			if err != nil {
				t.Fatalf("capsule bytes: %v", err)
			}
			if err := json.Unmarshal(data, &value); err != nil {
				t.Fatal(err)
			}
			if err := json.Unmarshal([]byte(got.stdout), &stdout); err != nil || !reflect.DeepEqual(stdout, value) {
				t.Fatalf("capsule stdout differs from file: %v", err)
			}
			delete(value, "exported_at")
			if bytes.Contains(data, []byte("/private/fixture")) {
				t.Fatal("capsule exposed a private path")
			}
			canonical, err := json.Marshal(value)
			if err != nil {
				t.Fatal(err)
			}
			return string(canonical)
		}
		wantCapsule, gotCapsule := capsule(run(t, goHost, args)), capsule(run(t, rust, args))
		if wantCapsule != gotCapsule {
			t.Errorf("support capsule differs\nGo: %s\nRust: %s", wantCapsule, gotCapsule)
		}
		recordGoParity(t, "capsule.json", []json.RawMessage{json.RawMessage(wantCapsule)})
	})
}

// Probe paths and evidence digests depend on the isolated checkout.
func nativeProbeProperties(properties []environment.ObservedProperty) []environment.ObservedProperty {
	stable := slices.Clone(properties)
	for i := range stable {
		stable[i].EvidenceRef = ""
		stable[i].EvidenceDigest = ""
	}
	return stable
}
