//go:build windows

package integration

import (
	"bytes"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
)

var windowsLaunchTargets = [][2]string{
	{"agy", "AGY_PATH"}, {"claude", "CLAUDE_CODE_PATH"}, {"codex", "CODEX_PATH"},
	{"cursor", "CURSOR_AGENT_PATH"}, {"grok", "GROK_PATH"}, {"omp", "OMP_PATH"},
	{"opencode", "OPENCODE_PATH"},
}

const windowsLaunchSkill = "---\nname: Fixture\ndescription: Tests Windows staging\n---\nTest the staged fixture.\n"

type windowsLaunchReceipt struct {
	Args   []string `json:"args"`
	Warm   bool     `json:"warm"`
	Root   bool     `json:"root"`
	Skills []string `json:"skills"`
	Exit   int      `json:"exit"`
}

func TestRustLaunchGoParity(t *testing.T) {
	host := rustHost(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	shim := os.Getenv("AGENTPACK_RUST_WINDOWS_LAUNCH_SHIM")
	if pm == "" || shim == "" {
		t.Skip("set the Windows PM library and synthetic launcher executable")
	}
	rust := installFrozenHost(t, host, pm)
	for _, target := range windowsLaunchTargets {
		library := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(target[0]))
		if library == "" {
			t.Fatalf("missing the %s library", target[0])
		}
		appendLaunchLibrary(t, rust, "harness_"+target[0], library)
	}
	reference := CompiledGoCLI(t)
	for _, target := range windowsLaunchTargets {
		t.Run("windows/"+target[0], func(t *testing.T) {
			command := target[0]
			if command == "cursor" {
				command = "agent"
			}
			var results [2]windowsLaunchReceipt
			for i, binary := range []string{reference, rust} {
				// Match named and empty arguments exactly, including their Win32 quoting.
				isolateWindowsLaunchFixture(t)
				t.Setenv("AGENTPACK_LIB_PM", pm)
				t.Setenv(target[1], shim)
				project, err := filepath.EvalSymlinks(t.TempDir())
				if err != nil {
					t.Fatal(err)
				}
				if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
					t.Fatal(err)
				}
				windowsPut(t, filepath.Join(project, ".agents", "skills", "fixture", "SKILL.md"), windowsLaunchSkill)
				windowsPut(t, filepath.Join(os.Getenv("HOME"), ".claude", "skills", "résumé", "SKILL.md"), "---\nname: native-resume\ndescription: Tests Windows Unicode paths\n---\nNative fixture.\n")
				// Codex login reads only this fixture credential, even on a runner with a keyring.
				windowsPut(t, filepath.Join(os.Getenv("CODEX_HOME"), "auth.json"), `{"OPENAI_API_KEY":"synthetic-windows-fixture"}`)
				args := []string{"fixture arg \", quoted", "", "résumé"}
				launch := func() ([]string, string, string) {
					output := windowsRun(t, binary, project, append([]string{command}, args...)...)
					argv := strings.Split(strings.TrimSuffix(output, "\x00"), "\x00")
					if len(argv) < len(args)+1 || !reflect.DeepEqual(argv[len(argv)-len(args):], args) {
						t.Fatalf("%s child argv = %q, want trailing %q", binary, argv, args)
					}
					cwd, err := filepath.EvalSymlinks(argv[0])
					if err != nil || !strings.EqualFold(project, cwd) {
						t.Fatalf("%s working directory = %q (%v), want %q", binary, cwd, err, project)
					}
					generation := windowsCurrentGeneration(t, project)
					return argv, cwd, generation
				}
				_, _, cold := launch()
				argv, _, warm := launch()
				inventory := windowsReadInventory(t, warm)
				staged, exists := inventory[target[0]]
				if !exists {
					t.Fatalf("%s staging inventory lacks %s: %v", binary, target[0], inventory)
				}
				skills := windowsFixtureSkills(staged)
				child := windowsCommand(t, binary, project, command, "--fixture-exit-37")
				diagnostics, err := child.CombinedOutput()
				if child.ProcessState == nil || child.ProcessState.ExitCode() != 37 {
					t.Fatalf("%s did not propagate the harness exit: %v\n%s", binary, err, diagnostics)
				}
				results[i] = windowsLaunchReceipt{Args: argv[len(argv)-len(args):], Warm: cold == warm, Root: exists, Skills: skills, Exit: child.ProcessState.ExitCode()}
				if i == 0 {
					recordGoParity(t, "launch.json", []windowsLaunchReceipt{results[0]})
				}
			}
			if !reflect.DeepEqual(results[0], results[1]) {
				t.Fatalf("Go launch %#v differs from Rust launch %#v", results[0], results[1])
			}
		})
	}
	for _, event := range []struct {
		name, control string
		exit          int
	}{{"ctrl-c", "0", 40}, {"ctrl-break", "1", 41}} {
		t.Run("windows/"+event.name, func(t *testing.T) {
			observeWindowsProcess(t, shim, [2]string{reference, rust}, pm, "--fixture-console", []string{event.control}, windowsInterruptReceipt{Control: int(event.control[0] - '0'), Exit: event.exit})
		})
	}
}

func isolateWindowsLaunchFixture(t *testing.T) {
	t.Helper()
	isolateRustLaunchFixture(t)
	// Go joins this setting to the user home on Windows.
	t.Setenv("PI_CONFIG_DIR", ".omp")
}

func windowsPut(t *testing.T, path, text string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(text), 0600); err != nil {
		t.Fatal(err)
	}
}

func windowsCommand(t *testing.T, binary, project string, args ...string) *exec.Cmd {
	t.Helper()
	cmd := exec.CommandContext(t.Context(), binary, append([]string{"--workspace", project, "--no-progress"}, args...)...)
	cmd.Dir = project
	return cmd
}

func windowsRun(t *testing.T, binary, project string, args ...string) string {
	t.Helper()
	cmd := windowsCommand(t, binary, project, args...)
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	output, err := cmd.Output()
	if err != nil {
		t.Fatalf("%s %v: %v\nstdout: %s\nstderr: %s", binary, args, err, output, &stderr)
	}
	return string(output)
}

func windowsCurrentGeneration(t *testing.T, project string) string {
	t.Helper()
	root, _, err := paths.StagingProjectDir(project)
	if err != nil {
		t.Fatal(err)
	}
	modes := filepath.Join(root, "modes")
	pointer, err := os.ReadFile(filepath.Join(modes, "default.current"))
	if err != nil {
		t.Fatal(err)
	}
	return filepath.Join(modes, strings.TrimSpace(string(pointer)))
}

func windowsReadInventory(t *testing.T, generation string) map[string]map[string]json.RawMessage {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(generation, ".staged.json"))
	if err != nil {
		t.Fatal(err)
	}
	var inventory map[string]map[string]json.RawMessage
	if err := json.Unmarshal(data, &inventory); err != nil {
		t.Fatal(err)
	}
	return inventory
}

func windowsFixtureSkills(inventory map[string]json.RawMessage) []string {
	skills := []string{}
	for relative := range inventory {
		if strings.HasSuffix(relative, "/fixture/SKILL.md") || relative == "skills/fixture/SKILL.md" {
			skills = append(skills, relative)
		}
	}
	slices.Sort(skills)
	return skills
}

type windowsSyncReceipt struct {
	Lock    string `json:"lock"`
	Skill   string `json:"skill"`
	Execute bool   `json:"execute"`
	Drift   bool   `json:"drift"`
}

func TestRustFrozenSyncGoParity(t *testing.T) {
	isolateWindowsLaunchFixture(t)
	host := rustHost(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm == "" {
		t.Skip("set the Windows candidate PM library")
	}
	rust := installFrozenHost(t, host, pm)
	db := os.Getenv("AGENTPACK_RUST_DB")
	if db == "" {
		t.Fatal("missing the DB library for the cache index")
	}
	appendLaunchLibrary(t, rust, "db", db)
	t.Setenv("AGENTPACK_LIB_DB", db)
	t.Setenv("AGENTPACK_LIB_PM", pm)
	for _, target := range windowsLaunchTargets {
		library := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(target[0]))
		if library == "" {
			t.Fatalf("missing the %s library", target[0])
		}
		appendLaunchLibrary(t, rust, "harness_"+target[0], library)
	}
	t.Run("windows", func(t *testing.T) {
		source := t.TempDir()
		windowsPut(t, filepath.Join(source, "SKILL.md"), windowsLaunchSkill)
		executable := filepath.Join(source, "bin", "fixture.cmd")
		windowsPut(t, executable, "@echo fixture\n")
		if err := paths.PackageFileMode(executable, 0755); err != nil {
			t.Fatal(err)
		}
		key, revision, _, digest, err := cache.CopyPackageDirToCache(source, "fixture:windows-frozen")
		if err != nil {
			t.Fatal(err)
		}
		reference := CompiledGoCLI(t)
		var results [2]windowsSyncReceipt
		for i, binary := range []string{reference, rust} {
			isolateWindowsLaunchFixture(t)
			project := t.TempDir()
			if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
				t.Fatal(err)
			}
			lock := lockfile.EmptyForProject(project)
			lock.Meta.Name = "fixture"
			url := cache.FileURL(source)
			lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: url, Commit: revision, CacheKey: key, ContentHash: digest}}
			original, err := lock.Encode()
			if err != nil {
				t.Fatal(err)
			}
			path := paths.LockPath(project)
			windowsPut(t, path, string(original))
			// Neither host has a cached entry for this exact pin in its new home.
			windowsRun(t, binary, project, "--quiet", "sync")
			windowsRun(t, binary, project, "sync", "--verify-only")
			generation := windowsCurrentGeneration(t, project)
			stage := filepath.Join(generation, "plugins", "agentpack-bundle", "skills", "fixture")
			skill, err := os.ReadFile(filepath.Join(stage, "SKILL.md"))
			if err != nil {
				t.Fatal(err)
			}
			mode, err := paths.PackageExecutable(filepath.Join(stage, "bin", "fixture.cmd"), 0)
			if err != nil || !mode {
				t.Fatalf("%s did not retain the Windows executable stream: %v", binary, err)
			}
			after, err := os.ReadFile(path)
			if err != nil || !bytes.Equal(original, after) {
				t.Fatalf("%s changed a frozen pin: %v", binary, err)
			}
			windowsPut(t, filepath.Join(project, "source", "SKILL.md"), windowsLaunchSkill)
			windowsPut(t, paths.ManifestPath(project), "name = 'fixture'\n[dependencies]\nfixture = { path = 'source' }\n")
			if err := os.Remove(path); err != nil {
				t.Fatal(err)
			}
			if got := windowsRun(t, binary, project, "sync", "--verify-only"); got != "Staging checks passed\n" {
				t.Fatalf("%s verify-only with a missing lock: %q", binary, got)
			}
			if rebuilt, err := lockfile.Load(project); err != nil || len(rebuilt.Packages) != 1 || rebuilt.Packages[0].Module != "fixture" || rebuilt.Packages[0].ContentHash == "" {
				t.Fatalf("%s verify-only did not recreate the pinned lock: %+v (%v)", binary, rebuilt, err)
			}
			if got := windowsCurrentGeneration(t, project); got != generation {
				t.Fatalf("%s verify-only published new staging: %q -> %q", binary, generation, got)
			}
			windowsPut(t, filepath.Join(stage, "SKILL.md"), "modified fixture\n")
			drift := windowsCommand(t, binary, project, "sync", "--verify-only")
			diagnostics, err := drift.CombinedOutput()
			detected := err != nil && bytes.Contains(diagnostics, []byte("staged tree does not match the last sync"))
			if !detected {
				t.Fatalf("%s did not report staged drift: %v\n%s", binary, err, diagnostics)
			}
			results[i] = windowsSyncReceipt{Lock: strings.ReplaceAll(string(original), url, "$SOURCE_URL"), Skill: string(skill), Execute: mode, Drift: detected}
			if i == 0 {
				recordGoParity(t, "sync.json", []windowsSyncReceipt{results[0]})
			}
		}
		if results[0] != results[1] {
			t.Fatalf("Go frozen sync %#v differs from Rust frozen sync %#v", results[0], results[1])
		}
	})
}

type windowsInterruptReceipt struct {
	Control int `json:"control"`
	Exit    int `json:"exit"`
}

type windowsWorkerJobReceipt struct {
	Released int `json:"released"`
	Shutdown int `json:"shutdown"`
}

func TestRustWindowsACPJobGoParity(t *testing.T) {
	host := rustHost(t)
	pm, db := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_DB")
	opencode, shim := os.Getenv("AGENTPACK_RUST_OPENCODE"), os.Getenv("AGENTPACK_RUST_WINDOWS_LAUNCH_SHIM")
	if pm == "" || db == "" || opencode == "" || shim == "" {
		t.Skip("set the Windows PM, DB, OpenCode libraries and synthetic launcher executable")
	}
	rust := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, rust, "db", db)
	appendLaunchLibrary(t, rust, "harness_opencode", opencode)
	t.Run("windows", func(t *testing.T) {
		t.Setenv("AGENTPACK_LIB_DB", db)
		observeWindowsProcess(t, shim, [2]string{CompiledGoCLI(t), rust}, pm, "--fixture-worker", nil, windowsWorkerJobReceipt{Released: 2, Shutdown: 2})
	})
}

func observeWindowsProcess[T comparable](t *testing.T, shim string, hosts [2]string, pm, command string, extra []string, want T) {
	t.Helper()
	for i, host := range hosts {
		isolateWindowsLaunchFixture(t)
		t.Setenv("AGENTPACK_LIB_PM", pm)
		t.Setenv("OPENCODE_PATH", shim)
		project := t.TempDir()
		if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
			t.Fatal(err)
		}
		if command == "--fixture-worker" {
			if i == 0 {
				// The Go gateway stages OpenCode before dispatching its worker.
				windowsRun(t, host, project, "opencode")
			} else {
				// The Rust worker provisions its private home and state database.
				if err := os.Remove(os.Getenv("AGENTPACK_HOME")); err != nil {
					t.Fatal(err)
				}
			}
		}
		cmd := exec.CommandContext(t.Context(), shim, append([]string{command, host}, extra...)...)
		cmd.Dir = project
		var stderr bytes.Buffer
		cmd.Stderr = &stderr
		output, err := cmd.Output()
		if err != nil {
			t.Fatalf("%s %s: %v\nstdout: %s\nstderr: %s", host, command, err, output, &stderr)
		}
		var got T
		if err := json.Unmarshal(output, &got); err != nil || got != want {
			t.Fatalf("%s %s gave %s (%v), want %+v", host, command, output, err, want)
		}
		if i == 0 {
			recordGoParity(t, "process.json", []T{got})
		}
	}
}
