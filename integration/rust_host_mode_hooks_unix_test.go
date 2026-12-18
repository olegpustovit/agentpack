//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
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

func testRustFullModeHooksGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm := os.Getenv("AGENTPACK_RUST_PM")
	if pm == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate library")
	}
	binary := installFrozenHost(t, host, pm)
	roots := map[string]string{
		"agy": "agy/agentpack-bundle", "claude": "plugins/agentpack-bundle", "codex": "codex-home",
		"cursor": "cursor/agentpack-bundle", "grok": "grok/agentpack-bundle", "omp": "omp", "opencode": "opencode",
	}
	for target := range roots {
		library := os.Getenv("AGENTPACK_RUST_" + strings.ToUpper(target))
		if library == "" {
			t.Skipf("set the candidate %s library", target)
		}
		appendLaunchLibrary(t, binary, "harness_"+target, library)
	}
	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	homes, err := codex.ProjectHomes(project)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(homes) })
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	writeLaunchMode(t, project, "review")
	source := t.TempDir()
	write := func(root, name, data string, mode os.FileMode) {
		t.Helper()
		file := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, []byte(data), mode); err != nil {
			t.Fatal(err)
		}
	}
	write(source, ".claude-plugin/plugin.json", `{"name":"fixture"}`, 0644)
	write(source, "hooks/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"]}]}]}}`, 0644)
	write(source, "hooks/check.sh", "#!/bin/sh\ntest -f \"$PLUGIN_ROOT/.claude-plugin/plugin.json\"\n", 0755)
	write(project, ".agents/hooks/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"AuthoredFixture","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/project.sh"]}]}]}}`, 0644)
	write(project, ".agents/hooks/project.sh", "#!/bin/sh\ntest -x \"$PLUGIN_ROOT/hooks/project.sh\"\n", 0755)
	write(os.Getenv("HOME"), ".codex/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"NativeFixture","hooks":[{"type":"command","command":"true"}]}]}}`, 0600)
	fake := filepath.Join(project, "opencode-stub")
	write(project, "opencode-stub", "#!/bin/sh\nexit 1\n", 0700)
	t.Setenv("OPENCODE_PATH", fake)
	key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:mode-hooks")
	if err != nil {
		t.Fatal(err)
	}
	definition := lockfile.EmptyForProject(project)
	definition.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
	if err := definition.Save(project); err != nil {
		t.Fatal(err)
	}
	canonicalBinary, err := filepath.EvalSymlinks(binary)
	if err != nil {
		t.Fatal(err)
	}
	var expected map[string]any
	for _, engine := range []string{"go", "rust"} {
		t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
		args := []string{"--workspace", project, "--mode", "review", "--no-progress", "sync"}
		if engine == "go" {
			runner := cli.NewRunner()
			var out bytes.Buffer
			runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), &out, &out
			if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
				t.Fatalf("Go sync exit %d: %v: %s", code, err, &out)
			}
		} else {
			command := exec.CommandContext(t.Context(), binary, args...)
			if out, err := command.CombinedOutput(); err != nil {
				t.Fatalf("Rust sync: %v: %s", err, out)
			}
		}
		generation, err := paths.StagingRootForMode(project, "review")
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = paths.ReleaseStagingSelections(filepath.Dir(filepath.Dir(generation))) })
		projected := map[string]any{}
		for target, relative := range roots {
			root := filepath.Join(generation, relative)
			if target == "codex" {
				root, err = codex.CurrentHome(project, "review")
				if err != nil {
					t.Fatal(err)
				}
			}
			config := map[string]string{"agy": "hooks.json", "codex": "hooks.json", "opencode": "agentpack-hooks/config.json", "omp": "hooks/pre/agentpack.json"}[target]
			if config == "" {
				config = "hooks/hooks.json"
			}
			canonical, err := filepath.EvalSymlinks(root)
			if err != nil {
				t.Fatal(err)
			}
			assetDir := "hooks/_packages"
			if target == "opencode" {
				assetDir = "agentpack-hooks/assets"
			}
			files := []string{config}
			if target != "grok" {
				files = append(files, filepath.Join(assetDir, key, "specs/000-000-000.json"))
				files = append(files, filepath.Join(assetDir, "dot-agents-dot-agents", "specs/000-000-000.json"))
			}
			for _, file := range files {
				data, err := os.ReadFile(filepath.Join(root, file))
				if err != nil {
					t.Fatalf("%s %s: %v", engine, target, err)
				}
				data = bytes.ReplaceAll(data, []byte(canonicalBinary), []byte("agentpack"))
				for _, path := range []string{canonical, root} {
					data = bytes.ReplaceAll(data, []byte(path), []byte("$ROOT"))
				}
				var parsed any
				if err := json.Unmarshal(data, &parsed); err != nil {
					t.Fatal(err)
				}
				projected[target+":"+file] = parsed
				if strings.Contains(file, "/specs/") {
					command := exec.CommandContext(t.Context(), binary, "hook-exec", "command", "--target", target, "--spec", filepath.Join(root, file))
					command.Stdin = strings.NewReader("{}")
					if out, err := command.CombinedOutput(); err != nil {
						t.Fatalf("%s %s hook: %v: %s", engine, target, err, out)
					}
				}
			}
		}
		if expected == nil {
			expected = projected
		} else {
			for path, want := range expected {
				if got := projected[path]; !reflect.DeepEqual(got, want) {
					t.Errorf("%s: Rust %+v, Go %+v", path, got, want)
				}
			}
		}
	}
}
