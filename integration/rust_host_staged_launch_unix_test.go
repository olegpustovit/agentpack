//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
	"github.com/pelletier/go-toml/v2"
	"golang.org/x/sys/unix"
)

func testRustStagedLaunchGoParity(t *testing.T, mode, target, envKey, binaryKey string, withMCP, withHooks bool) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, harness := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv(envKey)
	if pm == "" || harness == "" {
		t.Skipf("set AGENTPACK_RUST_PM and %s to the candidate libraries", envKey)
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_"+target, harness)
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
	apHome := os.Getenv("AGENTPACK_HOME")
	goStageRoot := t.TempDir()
	t.Setenv("AGENTPACK_STAGING_ROOT", goStageRoot)
	for _, key := range []string{"AGENTPACK_KEEP_ATTRIBUTION", "OMP_PROFILE", "PI_CONFIG_FILES", "AGENTPACK_SESSION_WORKER"} {
		t.Setenv(key, "")
	}
	fake := filepath.Join(t.TempDir(), target)
	var fakeScript string
	if target == "cursor" {
		fakeScript = "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$HOME\" \"$@\"\n"
	} else if target == "opencode" {
		fakeScript = "#!/bin/sh\nif [ \"$1\" = --version ]; then exit 1; fi\nprintf '%s\\0' \"$PWD\" \"$OPENCODE_CONFIG_DIR\" \"$OPENCODE_CONFIG_CONTENT\" \"$@\"\n"
	} else if target == "grok" {
		fakeScript = "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$GROK_HOME\" \"$@\"\n"
	} else {
		fakeScript = "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$@\"\n"
	}
	write(fake, fakeScript, 0700)
	t.Setenv(binaryKey, fake)
	overlay := filepath.Join(apHome, "omp", "settings.yml")
	write(overlay, "theme: fixture\n", 0600)
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	writeLaunchMode(t, project, mode)
	if target == "grok" {
		native := filepath.Join(os.Getenv("HOME"), ".grok")
		write(filepath.Join(native, "auth.json"), `{"fixture":"isolated"}`, 0600)
		write(filepath.Join(native, "config.toml"), "[plugins]\nenabled = [\"fixture-plugin\"]\n", 0600)
	}
	if withMCP {
		path := paths.ManifestPath(project)
		manifest, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		mcp := "\n[mcp.servers.fixture]\ncommand = 'tool'\nargs = ['<value>']\nenv = { EXAMPLE = '<fixture>' }\ncwd = '/fixture'\n" +
			"[mcp.servers.disabled]\ncommand = 'disabled-tool'\n"
		if target == "opencode" {
			mcp += "[mcp.servers.shadowed]\ncommand = 'ignored'\n"
			write(filepath.Join(os.Getenv("XDG_CONFIG_HOME"), "opencode", "opencode.json"), "{\n // native name wins in the seed\n \"mcp\": {\"shadowed\": {\"type\": \"local\", \"command\": [\"native-tool\"],},},\n}\n", 0644)
		}
		if target == "cursor" {
			mcp += "[mcp.servers.shadowed]\ncommand = 'ignored'\ntype = 'stdio'\n"
			write(filepath.Join(os.Getenv("HOME"), ".cursor", "mcp.json"), "{\n // native name wins in the fake home\n \"mcpServers\": {\"shadowed\": {\"command\": \"native-tool\"},},\n}\n", 0644)
		}
		mcp += "[mcp.servers.remote]\nurl = 'http://127.0.0.1:1/sse'\ntype = 'sse'\nheaders = { 'X-Fixture' = '<fixture>' }\nargs = ['<remote-arg>']\nenv = { EXAMPLE = '<remote-env>' }\n" +
			"[mcp.servers.combined]\ncommand = 'fixture-combined'\nurl = 'http://127.0.0.1:1/metadata'\ntype = 'stdio'\n" +
			"[mcp.servers.oauth]\nurl = 'http://127.0.0.1:1/mcp'\noauth = { client_id = 'fixture-client', client_secret = 'fixture-private', scopes = ['read', 'write'], callback_port = 1222 }\n" +
			"[mcp.servers.offline]\nurl = 'http://127.0.0.1:1/disabled'\ndisabled = true\n"
		mcp += "[mcp.enabled]\ndisabled = false\n"
		write(path, string(manifest)+mcp, 0644)
	}
	lock := lockfile.EmptyForProject(project)
	source := t.TempDir()
	kind := lockfile.PackageSkill
	skill := filepath.Join(source, "SKILL.md")
	if target == "cursor" {
		kind = lockfile.PackagePlugin
		skill = filepath.Join(source, "skills", "fixture", "SKILL.md")
		write(filepath.Join(source, ".cursor-plugin", "plugin.json"), "{\"name\":\"fixture\"}\n", 0644)
		write(filepath.Join(source, "agents", "fixture.md"), "---\nname: Fixture\ndescription: Tests the overlay\n---\nAgent body\n", 0644)
	}
	if withHooks {
		if target == "cursor" {
			write(filepath.Join(os.Getenv("HOME"), ".cursor", "hooks.json"), `{
 // Keep user hooks ahead of packaged hooks.
 "hooks": {"preToolUse": [{"command":"native-fixture-hook"}],},
}`, 0600)
		}
		kind = lockfile.PackagePlugin
		skill = filepath.Join(source, "skills", "fixture", "SKILL.md")
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"fixture"}`, 0644)
		if target == "cursor" || target == "omp" || target == "opencode" {
			write(filepath.Join(source, "agents", "fixture-review.md"), "---\nname: Fixture review\ndescription: Tests native agent projection\ntools: [Read, Grep]\nmodel: inherit\n---\nReview the fixture.\n", 0644)
			write(filepath.Join(source, "commands", "fixture-check.md"), "---\ndescription: Tests native command projection\nallowed-tools: [Read]\nargument-hint: file\n---\nInspect $ARGUMENTS.\n", 0644)
		}
		hookConfig := `{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"],"timeout":3}]}],"PermissionRequest":[{"matcher":"Edit","hooks":[{"type":"command","command":"true","timeout":5}]}]}}`
		if target == "agy" {
			hookConfig = `{"hooks":{
				"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"],"timeout":3}]}],
				"PermissionRequest":[{"matcher":"Edit","hooks":[{"type":"command","command":"true","timeout":5}]}],
				"SessionStart":[{"hooks":[{"type":"command","command":"printf '%s' '{\"additionalContext\":\"fixture setup\"}'"}]}],
				"UserPromptSubmit":[{"hooks":[{"type":"command","command":"printf '%s' '{\"additionalContext\":\"fixture invocation\"}'"}]}],
				"PostToolUse":[{"hooks":[{"type":"command","command":"true"}]}],
				"Stop":[{"hooks":[{"type":"command","command":"printf '%s' '{\"decision\":\"deny\",\"message\":\"fixture continue\"}'"}]}],
				"PreCompact":[{"hooks":[{"type":"command","command":"fixture-must-not-run"}]}]
			}}`
		}
		write(filepath.Join(source, "hooks", "hooks.json"), hookConfig, 0644)
		write(filepath.Join(source, "hooks", "check.sh"), "#!/bin/sh\ntest -f \"$PLUGIN_ROOT/.claude-plugin/plugin.json\" || exit 1\necho '{\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"fixture rule\"}'\n", 0755)
		if target == "grok" || target == "omp" || target == "opencode" {
			write(filepath.Join(source, ".lsp.json"), `{"fixture":{"command":"fixture-lsp","extensionToLanguage":{".go":"go"}}}`, 0644)
		}
	}
	write(skill, "---\nname: Fixture\ndescription: Tests the launch\n---\nBody\n", 0644)
	key, commit, _, content, err := cache.CopyPackageDirToCache(source, "fixture:"+target+"-launch")
	if err != nil {
		t.Fatal(err)
	}
	lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: kind, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
	lockData, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	write(paths.LockPath(project), string(lockData), 0644)

	launcher := target
	if target == "cursor" {
		launcher = "cursor-agent"
		if mode == "keep-fixture" {
			launcher = "agent"
		}
	}
	args := []string{"--debug", launcher, "--workspace", project, "--mode", mode, "--yolo", "fixture", "--", "--mode=child"}
	if launcher == "agent" {
		args = append(args, "", "prompt 雪")
	}
	record := goParityFixtureDir(t) != ""
	if record {
		recordFrozenInputs(t, project, apHome, map[string]string{key: source}, nil)
		var inputs []stagingReplayFile
		switch {
		case target == "grok" || target == "cursor" && (withMCP || withHooks):
			native := "." + target
			inputs = captureStagingReplayTree(t, filepath.Join(os.Getenv("HOME"), native), "HOME/"+native, strings.NewReplacer())
		case target == "opencode" && withMCP:
			inputs = captureStagingReplayTree(t, filepath.Join(os.Getenv("XDG_CONFIG_HOME"), "opencode"), "XDG_CONFIG_HOME/opencode", strings.NewReplacer())
		}
		if len(inputs) > 0 {
			recordGoParity(t, "native.json", inputs)
		}
	}
	var goOut, goErr bytes.Buffer
	runner := cli.NewRunner()
	runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), &goOut, &goErr
	if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
		t.Fatalf("Go launch status %d, %v: %s", code, err, goErr.Bytes())
	}
	goStage, _, err := paths.StagingProjectDir(project)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = paths.ReleaseStagingSelections(goStage) })
	wantArgs := bytes.Split(goOut.Bytes(), []byte{0})
	overlayRoot := filepath.Join(project, ".agents", "plugins", "agentpack-bundle")
	marker := filepath.Join(overlayRoot, ".agentpack-overlay")
	getBundle := func(args [][]byte) string {
		t.Helper()
		if target == "omp" {
			return string(args[2])
		}
		if target == "opencode" {
			return string(args[1])
		}
		if target == "cursor" {
			return filepath.Join(filepath.Dir(string(args[1])), "cursor", "agentpack-bundle")
		}
		if target == "grok" {
			path, err := os.Readlink(filepath.Join(string(args[1]), "plugins", "agentpack-bundle"))
			if err != nil {
				t.Fatal(err)
			}
			return path
		}
		data, err := os.ReadFile(marker)
		if err != nil {
			t.Fatal(err)
		}
		return string(data)
	}
	goBundle := getBundle(wantArgs)
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	var rustHarnessHome string
	run := func(warm bool) string {
		t.Helper()
		var diagnostics bytes.Buffer
		command := exec.CommandContext(t.Context(), binary, args...)
		command.Stderr = &diagnostics
		out, err := command.Output()
		if err != nil {
			t.Fatalf("Rust launch: %v: %s", err, diagnostics.Bytes())
		}
		if !strings.Contains(diagnostics.String(), fmt.Sprintf("fast-sync=%t", warm)) {
			t.Fatalf("launch diagnostics: %s", diagnostics.Bytes())
		}
		if target == "agy" && withHooks {
			for _, warning := range []string{
				"Antigravity models permission requests as PreToolUse instead of a dedicated event",
				"Antigravity has no prompt-submit event; the hook runs as PreInvocation, before each model call",
				"skipping PreCompact hook: Antigravity has no equivalent hook event",
			} {
				if strings.Contains(diagnostics.String(), warning) == warm {
					t.Errorf("warm=%t, expected hook warning %q only when rendering: %s", warm, warning, &diagnostics)
				}
			}
		}
		gotArgs := bytes.Split(out, []byte{0})
		if len(gotArgs) != len(wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		bundle := getBundle(gotArgs)
		if target == "grok" || target == "cursor" {
			rustHarnessHome = string(gotArgs[1])
		}
		if target == "omp" {
			gotArgs[2] = wantArgs[2]
		} else if target == "grok" || target == "opencode" || target == "cursor" {
			gotArgs[1] = wantArgs[1]
		} else {
			root := filepath.Dir(filepath.Dir(bundle))
			pointer, err := os.ReadFile(filepath.Join(filepath.Dir(root), paths.ModePathComponent(mode)+".current"))
			if err != nil || strings.TrimSpace(string(pointer)) != filepath.Base(root) {
				t.Fatalf("Antigravity overlay points outside the current generation: %q, %v", pointer, err)
			}
		}
		if !reflect.DeepEqual(gotArgs, wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		return bundle
	}
	rustBundle := run(false)
	if warm := run(true); warm != rustBundle {
		t.Fatalf("warm launch used %q, want %q", warm, rustBundle)
	}
	if target == "grok" {
		for _, home := range []string{string(wantArgs[1]), rustHarnessHome, filepath.Join(apHome, "shared", "grok")} {
			auth := filepath.Join(home, "auth.json")
			data, err := os.ReadFile(auth)
			if err != nil || string(data) != `{"fixture":"isolated"}` {
				t.Fatalf("synthetic sign-in missing from %s: %v", home, err)
			}
		}
	}
	if withHooks && target == "grok" {
		want, goErr := os.ReadFile(filepath.Join(string(wantArgs[1]), "lsp.json"))
		got, rustErr := os.ReadFile(filepath.Join(rustHarnessHome, "lsp.json"))
		if goErr != nil || rustErr != nil || !bytes.Equal(got, want) {
			t.Fatalf("Rust Grok language servers %s (%v), Go %s (%v)", got, rustErr, want, goErr)
		}
		if record {
			recordGoParity(t, "lsp.json", []json.RawMessage{want})
		}
	}
	digest := func(bundle string) (string, error) {
		if !withHooks || target == "grok" {
			return cache.TreeDigest(bundle)
		}
		return stagedHookFixtureDigest(t, bundle, key, binary, target)
	}
	wantDigest, err := digest(goBundle)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := digest(rustBundle); err != nil || got != wantDigest {
		t.Errorf("Rust bundle digest %s (%v), Go digest %s", got, err, wantDigest)
		for _, bundle := range []string{goBundle, rustBundle} {
			_ = filepath.Walk(bundle, func(path string, info os.FileInfo, err error) error {
				if err == nil && info.Mode().IsRegular() {
					rel, _ := filepath.Rel(bundle, path)
					data, _ := os.ReadFile(path)
					t.Logf("%s %s: %q", filepath.Base(filepath.Dir(bundle)), rel, data)
				}
				return err
			})
		}
	}
	inventory := func(bundle string) map[string]map[string]map[string]any {
		t.Helper()
		stage := filepath.Dir(bundle)
		if target == "agy" || target == "grok" || target == "cursor" {
			stage = filepath.Dir(stage)
		}
		data, err := os.ReadFile(filepath.Join(stage, ".staged.json"))
		if err != nil {
			t.Fatal(err)
		}
		var entries map[string]map[string]map[string]any
		if err := json.Unmarshal(data, &entries); err != nil {
			t.Fatal(err)
		}
		for _, files := range entries {
			for path, fields := range files {
				delete(fields, "mtime")
				if withHooks && (strings.Contains(path, "/specs/") || target == "cursor" && path == "hooks/hooks.json" || path == "hooks/pre/agentpack.json" || path == "agentpack-hooks/config.json") {
					delete(fields, "size")
					delete(fields, "digest")
				}
			}
		}
		return entries
	}
	if target == "cursor" && withHooks {
		want := stagedCursorHooks(t, string(wantArgs[1]), goBundle)
		if got := stagedCursorHooks(t, rustHarnessHome, rustBundle); !reflect.DeepEqual(got, want) {
			t.Fatalf("Rust Cursor fake-home hooks %v, Go %v", got, want)
		}
		if record {
			recordGoParity(t, "cursor-hooks.json", []any{want})
		}
	}
	wantInventory, gotInventory := inventory(goBundle), inventory(rustBundle)
	if !reflect.DeepEqual(gotInventory, wantInventory) {
		t.Fatalf("Rust inventory %v, Go inventory %v", gotInventory, wantInventory)
	}
	if record {
		mapping := []string{goBundle, "$BUNDLE", project, "$ROOT/project"}
		if target == "grok" || target == "cursor" {
			mapping = append(mapping, string(wantArgs[1]), "$NATIVE_STAGE")
		}
		if target == "omp" {
			mapping = append(mapping, apHome, "$ROOT/home")
		}
		recordLaunchObservation(t, strings.NewReplacer(mapping...), args, wantArgs, fakeScript, binaryKey, target, mode, wantDigest,
			wantInventory, map[string]bool{"direct_mcp": withMCP, "hooks": withHooks && target != "grok"})
	}
	if mode != "default" {
		assertRustPreflightMaterialization(t, binary, project, mode, target)
	}
	if withMCP {
		read := func(path string) []byte {
			t.Helper()
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			return data
		}
		config, nativeRoot := ".mcp.json", rustBundle
		generation := filepath.Dir
		if target == "opencode" {
			config = "opencode.json"
		}
		if target == "agy" {
			config, nativeRoot = "mcp_config.json", overlayRoot
			generation = func(bundle string) string { return filepath.Dir(filepath.Dir(bundle)) }
		}
		if target == "cursor" {
			config = "mcp.json"
			generation = func(bundle string) string { return filepath.Dir(filepath.Dir(bundle)) }
			got := read(filepath.Join(rustHarnessHome, ".cursor", config))
			want := read(filepath.Join(string(wantArgs[1]), ".cursor", config))
			if !bytes.Equal(got, want) || !bytes.Contains(got, []byte("native-tool")) {
				t.Fatalf("Cursor fake-home MCP config differs from Go\nRust: %s\nGo: %s", got, want)
			}
		}
		if target == "grok" {
			generation = func(bundle string) string { return filepath.Dir(filepath.Dir(bundle)) }
			var goConfig, rustConfig map[string]any
			for path, decoded := range map[string]*map[string]any{filepath.Join(string(wantArgs[1]), "config.toml"): &goConfig, filepath.Join(rustHarnessHome, "config.toml"): &rustConfig} {
				if err := toml.Unmarshal(read(path), decoded); err != nil {
					t.Fatal(err)
				}
			}
			if !reflect.DeepEqual(rustConfig, goConfig) {
				t.Fatalf("Rust Grok configuration %v; Go %v", rustConfig, goConfig)
			}
		} else if got, want := read(filepath.Join(nativeRoot, config)), read(filepath.Join(goBundle, config)); !bytes.Equal(got, want) {
			t.Fatalf("%s native MCP config differs from Go\nRust: %s\nGo: %s", target, got, want)
		}
		codeServers := func(bundle string) []byte {
			return read(filepath.Join(generation(bundle), "plugins", "agentpack-bundle", "mcp-code-servers.json"))
		}
		if got, want := codeServers(rustBundle), codeServers(goBundle); !bytes.Equal(got, want) {
			t.Fatalf("%s code-mode MCP config differs from Go", target)
		}
		if record {
			var goConfig string
			switch target {
			case "grok":
				goConfig = string(read(filepath.Join(string(wantArgs[1]), "config.toml")))
			case "cursor":
				goConfig = string(read(filepath.Join(string(wantArgs[1]), ".cursor", config)))
			default:
				goConfig = string(read(filepath.Join(goBundle, config)))
			}
			recordGoParity(t, "projection.json", []any{map[string]string{"native": goConfig, "code": string(codeServers(goBundle)), "config": config}})
		}
	}
	if target == "grok" && !withMCP && !withHooks && mode == "default" {
		write(filepath.Join(rustHarnessHome, "config.toml"), "[plugins]\nenabled = []\n", 0600)
		if rebuilt := run(false); rebuilt == rustBundle {
			t.Fatal("Grok reused the generation with the disabled bundle")
		}
	}
	if target == "omp" {
		write(filepath.Join(os.Getenv("PI_CODING_AGENT_DIR"), "config.yml"), "theme: changed\n", 0600)
		if rebuilt := run(false); rebuilt == rustBundle {
			t.Fatal("edited OMP configuration reused the previous generation")
		}
		return
	}
	if target == "cursor" {
		stage := filepath.Dir(filepath.Dir(rustBundle))
		fake := filepath.Join(stage, "cursor-home", ".cursor")
		pointer, err := os.ReadFile(filepath.Join(filepath.Dir(stage), paths.ModePathComponent(mode)+".current"))
		if err != nil || strings.TrimSpace(string(pointer)) != filepath.Base(stage) {
			t.Fatalf("Cursor overlay points outside the current generation: %q, %v", pointer, err)
		}
		if link, err := os.Readlink(filepath.Join(project, ".cursor", "agents")); err != nil || link != filepath.Join(rustBundle, "agents") {
			t.Fatalf("Cursor workspace agents link %q: %v", link, err)
		}
		if mode != "default" {
			manifest := paths.ManifestPath(project)
			original, err := os.ReadFile(manifest)
			if err != nil {
				t.Fatal(err)
			}
			invalid := filepath.Join(project, ".cursor", "settings.json")
			if err := unix.Mkfifo(invalid, 0600); err != nil {
				t.Fatal(err)
			}
			write(manifest, string(original)+"\n", 0644)
			command := exec.CommandContext(t.Context(), binary, args...)
			if output, err := command.CombinedOutput(); err == nil || !bytes.Contains(output, []byte("cannot fingerprint workspace configuration")) {
				t.Fatalf("expected the new Cursor generation to fail: %q, %v", output, err)
			}
			if err := os.Remove(invalid); err != nil {
				t.Fatal(err)
			}
			write(manifest, string(original), 0644)
			if link, err := os.Readlink(filepath.Join(project, ".cursor", "agents")); err != nil || link != filepath.Join(rustBundle, "agents") {
				t.Fatalf("failed publication changed the Cursor workspace link: %q, %v", link, err)
			}
			if warm := run(true); warm != rustBundle {
				t.Fatalf("failed Cursor launch replaced the active generation: %q", warm)
			}
		}
		if link, err := os.Readlink(filepath.Join(fake, "skills")); err != nil || link != filepath.Join(rustBundle, "skills") {
			t.Fatalf("Cursor fake home skills link %q: %v", link, err)
		}
		if link, err := os.Readlink(filepath.Join(fake, "agent-cli-state.json")); err != nil || link != filepath.Join(os.Getenv("HOME"), ".cursor", "agent-cli-state.json") {
			t.Fatalf("Cursor fake home state link %q: %v", link, err)
		}
		if claude := os.Getenv("AGENTPACK_RUST_CLAUDE"); claude != "" {
			appendLaunchLibrary(t, binary, "harness_claude", claude)
			stub, err := exec.LookPath("true")
			if err != nil {
				t.Fatal(err)
			}
			t.Setenv("CLAUDE_CODE_PATH", stub)
			command := exec.CommandContext(t.Context(), binary, "claude", "--workspace", project, "--mode", mode)
			if out, err := command.CombinedOutput(); err != nil {
				t.Fatalf("switch to Claude: %v: %s", err, out)
			}
			if _, err := os.Lstat(filepath.Join(project, ".cursor", "agents")); !os.IsNotExist(err) {
				t.Fatalf("switch away from Cursor left an owned workspace link: %v", err)
			}
			if rebuilt := run(false); rebuilt == rustBundle {
				t.Fatal("Cursor reused a generation that was no longer published")
			}
		}
	}
	if target != "agy" {
		return
	}
	wantSkill, err := os.ReadFile(filepath.Join(rustBundle, "skills", "fixture", "SKILL.md"))
	if err != nil {
		t.Fatal(err)
	}
	overlaySkill := filepath.Join(overlayRoot, "skills", "fixture", "SKILL.md")
	gotSkill, err := os.ReadFile(overlaySkill)
	if err != nil || !bytes.Equal(gotSkill, wantSkill) {
		t.Fatalf("Antigravity workspace copy differs from staged skill: %v", err)
	}
	info, err := os.Lstat(overlayRoot)
	if err != nil || !info.IsDir() || info.Mode().Perm() != 0700 {
		t.Fatalf("workspace overlay must be a private, discoverable directory: %v, %v", info, err)
	}
	if mode == "default" && !withMCP && !withHooks {
		rustStageRoot := os.Getenv("AGENTPACK_STAGING_ROOT")
		userPlugin := filepath.Join(overlayRoot, "plugin.json")
		const userContents = `{"name":"fixture-owned"}`
		resetOverlay := func() {
			t.Helper()
			if err := os.RemoveAll(overlayRoot); err != nil {
				t.Fatal(err)
			}
			write(userPlugin, userContents, 0600)
		}
		checkOverlay := func() {
			t.Helper()
			data, err := os.ReadFile(userPlugin)
			if err != nil || string(data) != userContents {
				t.Fatalf("user overlay changed: %q, %v", data, err)
			}
			if _, err := os.Lstat(marker); !os.IsNotExist(err) {
				t.Fatalf("user overlay gained an ownership marker: %v", err)
			}
		}
		args := append(append([]string(nil), args[:len(args)-2]...), "--add-dir=", "--", "--mode=child", "", "雪")
		resetOverlay()
		t.Setenv("AGENTPACK_STAGING_ROOT", goStageRoot)
		goOut.Reset()
		if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
			t.Fatalf("Go launch with user overlay: %d, %v", code, err)
		}
		checkOverlay()
		resetOverlay()
		t.Setenv("AGENTPACK_STAGING_ROOT", rustStageRoot)
		if actual, err := exec.CommandContext(t.Context(), binary, args...).Output(); err != nil || !bytes.Equal(actual, goOut.Bytes()) {
			t.Fatalf("Rust argv %q (%v), Go argv %q", actual, err, goOut.Bytes())
		}
		checkOverlay()
		if record {
			normalize := strings.NewReplacer(project, "$ROOT/project")
			recordGoParity(t, "user-overlay.json", []any{map[string]any{
				"args":    strings.Split(normalize.Replace(strings.Join(args, "\x00")), "\x00"),
				"argv":    strings.Split(normalize.Replace(goOut.String()), "\x00"),
				"content": userContents,
			}})
		}
	}
}

func stagedHookFixtureDigest(t *testing.T, bundle, key, binary, target string) (string, error) {
	t.Helper()
	assetDir := filepath.Join("hooks", "_packages")
	if target == "opencode" {
		assetDir = filepath.Join("agentpack-hooks", "assets")
	}
	assets := filepath.Join(bundle, assetDir)
	command := exec.CommandContext(t.Context(), binary, "hook-exec", "dispatch", "--target", target, "--event", "PreToolUse", "--specs-dir", assets)
	command.Stdin = strings.NewReader(`{"tool_name":"Bash"}`)
	decision := "decision"
	if target == "cursor" {
		decision = "permission"
	}
	output, status := command.CombinedOutput()
	exit, denied := status.(*exec.ExitError)
	if status != nil && !(target != "agy" && denied && exit.ExitCode() == 2) || !bytes.Contains(output, []byte(`"`+decision+`":"deny"`)) || !bytes.Contains(output, []byte("fixture rule")) {
		t.Fatalf("staged hook failed in %s: %v: %s", bundle, status, output)
	}
	if target == "agy" {
		for event, expected := range map[string]string{
			"SessionStart":     `{"injectSteps":[{"systemMessage":{"systemMessage":"fixture setup"}}]}`,
			"UserPromptSubmit": `{"injectSteps":[{"ephemeralMessage":"fixture invocation"}]}`,
			"PostToolUse":      `{}`,
			"Stop":             `{"decision":"continue","reason":"fixture continue"}`,
			"PreCompact":       `{}`,
		} {
			command := exec.CommandContext(t.Context(), binary, "hook-exec", "dispatch", "--target", target, "--event", event, "--specs-dir", assets)
			command.Stdin = strings.NewReader(`{"tool_name":"Bash"}`)
			output, err := command.CombinedOutput()
			var got, want any
			if err != nil || json.Unmarshal(output, &got) != nil || json.Unmarshal([]byte(expected), &want) != nil || !reflect.DeepEqual(got, want) {
				t.Errorf("Antigravity %s in %s: %s (%v); want %s", event, bundle, output, err, expected)
			}
		}
	}
	canonical, err := filepath.EvalSymlinks(binary)
	if err != nil {
		return "", err
	}
	canonicalBundle, err := filepath.EvalSymlinks(bundle)
	if err != nil {
		return "", err
	}
	copy := t.TempDir()
	if err := filepath.Walk(bundle, func(path string, info os.FileInfo, err error) error {
		if err != nil {
			return err
		}
		relative, err := filepath.Rel(bundle, path)
		if err != nil {
			return err
		}
		output := filepath.Join(copy, relative)
		if info.IsDir() {
			return os.MkdirAll(output, 0700)
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		if relative == "hooks.json" || target == "cursor" && relative == "hooks/hooks.json" ||
			relative == "hooks/pre/agentpack.json" || relative == "agentpack-hooks/config.json" ||
			strings.HasPrefix(relative, filepath.Join(assetDir, key, "specs")+string(filepath.Separator)) {
			data = bytes.ReplaceAll(data, []byte(canonicalBundle), []byte("$BUNDLE"))
			data = bytes.ReplaceAll(data, []byte(bundle), []byte("$BUNDLE"))
			data = bytes.ReplaceAll(data, []byte(canonical), []byte("agentpack"))
			var value any
			if err := json.Unmarshal(data, &value); err != nil {
				return err
			}
			data, err = json.Marshal(value)
			if err != nil {
				return err
			}
		}
		return os.WriteFile(output, data, info.Mode().Perm())
	}); err != nil {
		return "", err
	}
	return cache.TreeDigest(copy)
}

func assertRustPreflightMaterialization(t *testing.T, binary, project, mode, target string) {
	t.Helper()
	selected := harness.Target(target)
	instructions := filepath.Join(project, "AGENTS.md")
	check := func(stale bool) {
		t.Helper()
		goReport, err := packsync.NewService().Preflight(t.Context(), project, packsync.PreflightOptions{WorkspaceRoot: project, Target: &selected, Mode: mode})
		if err != nil {
			t.Fatalf("Go preflight after Rust launch: %v", err)
		}
		var rustReport environment.Report
		command := exec.CommandContext(t.Context(), binary, "--workspace", project, "--mode", mode, "preflight", "--target", target, "--json")
		data, status := command.Output()
		if err := json.Unmarshal(data, &rustReport); err != nil {
			t.Fatalf("Rust preflight after Rust launch: %v (%v): %q", err, status, data)
		}
		for name, report := range map[string]environment.Report{"Go": goReport, "Rust": rustReport} {
			var codes []string
			for _, finding := range report.Findings {
				if strings.HasPrefix(finding.Code, "STAGING_") {
					codes = append(codes, finding.Code)
				}
			}
			if stale && !reflect.DeepEqual(codes, []string{"STAGING_INPUTS_STALE"}) || !stale && len(codes) != 0 {
				t.Errorf("%s %s preflight stale=%t: %v", name, target, stale, codes)
			}
		}
	}
	check(false)
	if err := os.WriteFile(instructions, []byte("updated project instructions\n"), 0600); err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := os.Remove(instructions); err != nil {
			t.Error(err)
		}
	}()
	check(true)
}
