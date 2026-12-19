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
	"github.com/olegpustovit/agentpack/internal/harness/grok"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func testRustFullModeHooksGoParity(t *testing.T) {
	t.Run("classic", func(t *testing.T) { testRustFullModeHooksProfile(t, false) })
	t.Run("native_opencode", func(t *testing.T) { testRustFullModeHooksProfile(t, true) })
}

func testRustFullModeHooksProfile(t *testing.T, nativeOpenCode bool) {
	isolateRustLaunchFixture(t)
	if nativeOpenCode {
		t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "yes")
	}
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
	write(source, ".claude-plugin/plugin.json", `{"name":"fixture","lspServers":["lsp-extra.json",{"fixture":{"command":"sh","args":["${PLUGIN_ROOT}/scripts/lsp.sh"],"env":{"CACHE":"${PLUGIN_DATA}"},"extensionToLanguage":{".go":"go"},"initializationOptions":{"fixture":true}}}]}`, 0644)
	write(source, ".cursor-plugin/plugin.json", `{"name":"fixture"}`, 0644)
	write(source, ".lsp.json", `{"fixture":{"command":"ignored","extensionToLanguage":{".go":"go"}},"incomplete":{"command":"ignored"}}`, 0644)
	write(source, "lsp-extra.json", "{\n// Declared JSONC source\n\"extra\":{\"command\":\"extra\",\"extensionToLanguage\":{\".rs\":\"rust\"}},\n}\n", 0644)
	write(source, "hooks/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"]}]}]}}`, 0644)
	write(source, "hooks/check.sh", `#!/bin/sh
test -f "$PLUGIN_ROOT/.claude-plugin/plugin.json" && test ! -e "$PLUGIN_ROOT/.cursor-plugin/plugin.json"
`, 0755)
	write(source, "scripts/lsp.sh", "#!/bin/sh\nexit 0\n", 0755)
	write(source, ".mcp.json", `{"local":{"command":"sh","args":["${PLUGIN_ROOT}/scripts/lsp.sh"],"cwd":"."}}`, 0600)
	definitionPath := paths.ManifestPath(project)
	definitionBytes, err := os.ReadFile(definitionPath)
	if err != nil {
		t.Fatal(err)
	}
	write(project, "agentpack.toml", strings.Replace(string(definitionBytes), "[modes.review]\nbase = \"all\"", "[modes.review]\nbase = \"all\"\ndisable = [\".agents:mcp.json\", \"package-path:local/fixture:.cursor-plugin/plugin.json\"]", 1), 0600)
	write(project, ".agents/mcp.json", "{\"excluded\":{\"url\":\"http://127.0.0.1:1/mcp\"}}", 0600)
	write(source, ".cursor/commands/inspect.md", "---\nname: Inspect\ndescription: Inspect changes\nallowed-tools: [Read, Grep]\nargument-hint: '[revision]'\narguments:\n  revision: HEAD\n---\nInspect the changes.\n", 0644)
	write(source, ".claude/agents/team/review.md", "---\nname: Review\ndescription: Review changes\n---\nReview the changes.\n", 0644)
	write(source, "skills/native-shadow/SKILL.md", "---\nname: native-shadow\ndescription: Tests native shadowing\n---\nPackaged skill.\n", 0644)
	write(source, "commands/native-shadow-command.md", "---\ndescription: Tests native shadowing\n---\nPackaged command.\n", 0644)
	write(source, "agents/native-shadow-agent.md", "---\ndescription: Tests native shadowing\n---\nPackaged agent.\n", 0644)
	write(os.Getenv("HOME"), ".claude/skills/NATIVE-SHADOW/SKILL.md", "Native user skill.\n", 0644)
	write(os.Getenv("HOME"), ".claude/commands/team/NATIVE-SHADOW-COMMAND.md", "Native user command.\n", 0644)
	write(os.Getenv("HOME"), ".grok/agents/team/NATIVE-SHADOW-AGENT.md", "Native Grok agent.\n", 0644)
	write(source, "rules/fixture.mdc", "---\ndescription: Project guidance\nalwaysApply: true\n---\nUse the fixture guidance.\n", 0644)
	write(source, "rules/team/review.MD", "---\ndescription: Review changes\n---\nReview this file.\n", 0644)
	write(source, "rules/team/scoped.MDC", "---\ndescription: Review Go files\nglobs: ['**/*.go', '**/*.mod']\n---\nReview the Go changes.\n", 0644)
	write(project, ".agents/hooks/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"AuthoredFixture","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/scripts/project.sh"]}]}]}}`, 0644)
	write(project, ".agents/scripts/project.sh", "#!/bin/sh\ntest -x \"$PLUGIN_ROOT/scripts/project.sh\"\n", 0755)
	write(project, ".agents/.agentpack-bundle-fixture/runtime.json", "{}", 0600)
	write(project, ".agents/commands/project-check.md", "---\nname: Project check\ndescription: Check project files\n---\nCheck project files.\n", 0644)
	write(project, ".agents/agents/team/project-review.md", "---\nname: Project review\ndescription: Review project files\n---\nReview project files.\n", 0644)
	write(project, ".agents/codex/hooks.json", `{"hooks":{"PreToolUse":[{"matcher":"WorkspaceFixture","hooks":[{"type":"command","command":"echo workspace-codex-hook"}]}]}}`, 0644)
	write(project, ".agents/rules/team/workspace.mdc", "---\ndescription: Workspace guidance\nalwaysApply: true\n---\nUse the workspace guidance.\n", 0644)
	const userGuide = "# Authored guide\n\nKeep this workspace note.\n"
	write(project, ".agents/AGENTS.md", userGuide, 0644)
	write(project, ".agents/CLAUDE.md", userGuide, 0644)
	write(os.Getenv("HOME"), ".codex/hooks.json", `{"PreToolUse":[{"matcher":"NativeFixture","type":"command","command":"true","timeout":2,"async":true}]}`, 0600)
	fake := filepath.Join(project, "opencode-stub")
	if nativeOpenCode {
		write(project, "opencode-stub", "#!/bin/sh\nprintf '2.1.0\\n'\n", 0700)
		write(project, "opencode.json", `{"lsp":{"extra":{"command":["native-extra"],"extensions":[".rs"]}},"mcp":{"local":{"command":["native-tool"],"type":"local"}}}`, 0600)
	} else {
		write(project, "opencode-stub", "#!/bin/sh\nexit 1\n", 0700)
	}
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
			lspFile := ""
			switch target {
			case "claude", "omp":
				lspFile = filepath.Join(root, ".lsp.json")
			case "opencode":
				lspFile = filepath.Join(root, "opencode.json")
				if nativeOpenCode {
					lspFile = filepath.Join(root, "agentpack-config.json")
				}
			case "grok":
				home, err := grok.StagingHome(project, "review")
				if err != nil {
					t.Fatal(err)
				}
				lspFile = filepath.Join(home, "lsp.json")
				config, err := os.ReadFile(filepath.Join(home, "config.toml"))
				if err != nil || !bytes.Contains(config, []byte("lsp_tools = true")) {
					t.Fatalf("%s Grok LSP tools missing from config: %v", engine, err)
				}
			}
			if lspFile != "" {
				data, err := os.ReadFile(lspFile)
				if err != nil {
					t.Fatal(err)
				}
				canonicalGeneration, err := filepath.EvalSymlinks(generation)
				if err != nil {
					t.Fatal(err)
				}
				serverScript := filepath.Join(canonicalGeneration, "plugin-roots", key[:16], "scripts", "lsp.sh")
				if info, err := os.Stat(serverScript); err != nil || info.Mode()&0111 == 0 {
					t.Fatalf("%s language server package lost its executable: %v", engine, err)
				}
				data = bytes.ReplaceAll(data, []byte(canonicalGeneration), []byte("$GENERATION"))
				data = bytes.ReplaceAll(data, []byte(generation), []byte("$GENERATION"))
				var config map[string]any
				if err := json.Unmarshal(data, &config); err != nil {
					t.Fatal(err)
				}
				if target == "opencode" {
					config, _ = config["lsp"].(map[string]any)
				}
				expectExtra := target != "opencode" || !nativeOpenCode
				expectedCount := 1
				if expectExtra {
					expectedCount++
				}
				if len(config) != expectedCount || config["fixture"] == nil || (config["extra"] != nil) != expectExtra {
					t.Fatalf("%s %s language servers: %v", engine, target, config)
				}
				if target == "opencode" {
					projected[target+":lsp"] = config
				} else {
					projected[target+":lsp"] = string(data)
				}
			}
			script := filepath.Join(root, "scripts", "lsp.sh")
			info, err := os.Stat(script)
			if target == "omp" || target == "cursor" {
				if err != nil || info.Mode()&0111 == 0 {
					t.Fatalf("%s %s lost its native script: %v", engine, target, err)
				}
			} else if !os.IsNotExist(err) {
				t.Fatalf("%s %s staged a script outside its native layout: %v", engine, target, err)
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
				authored := filepath.Join(root, assetDir, "dot-agents-dot-agents", "package")
				if info, err := os.Stat(filepath.Join(authored, "scripts", "project.sh")); err != nil || info.Mode()&0111 == 0 {
					t.Fatalf("%s %s lost the authored hook executable: %v", engine, target, err)
				}
				if _, err := os.Stat(filepath.Join(authored, ".agentpack-bundle-fixture")); !os.IsNotExist(err) {
					t.Fatalf("%s %s copied generated overlay state into the hook assets: %v", engine, target, err)
				}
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
			for file, shadowed := range map[string]bool{
				"skills/native-shadow/SKILL.md":     target == "claude" || target == "grok",
				"commands/native-shadow-command.md": target == "claude" || target == "grok",
				"agents/native-shadow-agent.md":     target == "grok",
			} {
				if (target == "agy" || target == "codex") && !strings.HasPrefix(file, "skills/") {
					continue
				}
				_, err := os.Stat(filepath.Join(root, file))
				if shadowed && !os.IsNotExist(err) || !shadowed && err != nil {
					t.Fatalf("%s %s: %s shadowed=%v: %v", engine, target, file, shadowed, err)
				}
			}
			command, agent := "commands/inspect.md", "agents/review.md"
			if target == "agy" || target == "codex" {
				command = "skills/inspect/SKILL.md"
			}
			if target == "codex" {
				agent = "agents/review.toml"
			}
			if target == "opencode" {
				agent = "agents/team/review.md"
			}
			files = []string{command, agent}
			if target == "agy" {
				files = append(files, "rules/fixture.md", "rules/team/review.MD", "rules/team/scoped.md")
			}
			if target == "claude" {
				files = append(files, "commands/project-check.md", "agents/team/project-review.md")
				for _, file := range files[2:] {
					source, sourceErr := os.Stat(filepath.Join(project, ".agents", file))
					staged, stagedErr := os.Stat(filepath.Join(root, file))
					if sourceErr != nil || stagedErr != nil || !os.SameFile(source, staged) {
						t.Fatalf("%s authored overlay %s did not retain its inode: %v, %v", engine, file, sourceErr, stagedErr)
					}
				}
				const rule = "rules/dot-agents--team--workspace.mdc"
				source, sourceErr := os.Stat(filepath.Join(project, ".agents", "rules/team/workspace.mdc"))
				staged, stagedErr := os.Stat(filepath.Join(root, rule))
				if sourceErr != nil || stagedErr != nil || !os.SameFile(source, staged) {
					t.Fatalf("%s authored rule did not retain its inode: %v, %v", engine, sourceErr, stagedErr)
				}
				files = append(files, rule)
			}
			if target == "codex" {
				files = append(files, "skills/project-check/SKILL.md", "skills/project-review/SKILL.md")
			}
			for _, file := range files {
				data, err := os.ReadFile(filepath.Join(root, file))
				if err != nil {
					t.Fatalf("%s %s: %v", engine, target, err)
				}
				projected[target+":"+file] = string(data)
			}
			if target == "codex" || target == "opencode" {
				data, err := os.ReadFile(filepath.Join(root, "AGENTS.md"))
				if err != nil || !bytes.Contains(data, []byte("Use the fixture guidance.")) || !bytes.Contains(data, []byte("Use the workspace guidance.")) {
					t.Fatalf("%s %s guidance: %v: %s", engine, target, err, data)
				}
				projected[target+":guidance"] = string(data)
				if target == "codex" {
					original, err := os.ReadFile(filepath.Join(project, ".agents", "AGENTS.md"))
					if err != nil || string(original) != userGuide || !bytes.HasPrefix(data, []byte(userGuide)) {
						t.Fatalf("%s changed or lost the authored Codex guide: %v: %s", engine, err, original)
					}
				}
			}
			if target == "omp" || target == "grok" {
				guide := filepath.Join(root, "rules", "agentpack-guidance.md")
				if target == "grok" {
					home, err := grok.StagingHome(project, "review")
					if err != nil {
						t.Fatal(err)
					}
					guide = filepath.Join(home, "AGENTS.md")
				}
				data, err := os.ReadFile(guide)
				if err != nil || !bytes.Contains(data, []byte("Use the fixture guidance.")) || !bytes.Contains(data, []byte("Use the workspace guidance.")) {
					t.Fatalf("%s %s guidance: %v: %s", engine, target, err, data)
				}
				if bytes.Contains(data, []byte("# Attribution policy")) == nativeOpenCode {
					t.Fatalf("%s %s attribution policy: %s", engine, target, data)
				}
				projected[target+":guidance"] = string(data)
			}
			if target == "claude" {
				original, readErr := os.Stat(filepath.Join(project, ".agents", "CLAUDE.md"))
				linked, linkErr := os.Stat(filepath.Join(root, "CLAUDE.md"))
				if readErr != nil || linkErr != nil || !os.SameFile(original, linked) {
					t.Fatalf("%s did not link authored CLAUDE.md: %v, %v", engine, readErr, linkErr)
				}
				settings, err := os.ReadFile(filepath.Join(root, "agentpack-settings.json"))
				if err != nil {
					t.Fatal(err)
				}
				var overlay map[string]any
				if err := json.Unmarshal(settings, &overlay); err != nil {
					t.Fatal(err)
				}
				if !reflect.DeepEqual(overlay["enabledMcpjsonServers"], []any{"local"}) || (overlay["attribution"] == nil) != nativeOpenCode {
					t.Fatalf("%s Claude settings overlay: %s", engine, settings)
				}
				projected[target+":settings"] = string(settings)
				guide := filepath.Join(root, "_agentpack", "guidance.md")
				data, err := os.ReadFile(guide)
				if err != nil || !bytes.Contains(data, []byte("Use the fixture guidance.")) || !bytes.Contains(data, []byte("Use the workspace guidance.")) {
					t.Fatalf("%s Claude guidance: %v: %s", engine, err, data)
				}
				projected[target+":guidance"] = string(data)
				command := exec.CommandContext(t.Context(), binary, "hook-exec", "inject-guidance", "--target", "claude", "--event", "SessionStart", "--file", guide)
				command.Stdin = strings.NewReader("{}")
				if out, err := command.CombinedOutput(); err != nil || !bytes.Contains(out, []byte("Use the fixture guidance.")) {
					t.Fatalf("%s Claude guidance hook: %v: %s", engine, err, out)
				}
			}
		}
		servers, err := os.ReadFile(filepath.Join(generation, "plugins", "agentpack-bundle", mcp.CodeServersFile))
		if err != nil {
			t.Fatal(err)
		}
		canonicalGeneration, err := filepath.EvalSymlinks(generation)
		if err != nil {
			t.Fatal(err)
		}
		servers = bytes.ReplaceAll(servers, []byte(canonicalGeneration), []byte("$GENERATION"))
		servers = bytes.ReplaceAll(servers, []byte(generation), []byte("$GENERATION"))
		var catalogue map[string]map[string]mcp.CodeServer
		if err := json.Unmarshal(servers, &catalogue); err != nil {
			t.Fatal(err)
		}
		wantRoot := filepath.Join("$GENERATION", "plugin-roots", key[:16])
		for target := range roots {
			if target == "opencode" && nativeOpenCode {
				if _, present := catalogue[target]["local"]; present {
					t.Fatalf("%s code mode overwrote the native OpenCode server", engine)
				}
				continue
			}
			server := catalogue[target]["local"]
			if server.Cwd != wantRoot || !reflect.DeepEqual(server.Args, []string{filepath.Join(wantRoot, "scripts", "lsp.sh")}) {
				t.Fatalf("%s %s MCP package roots: %+v", engine, target, server)
			}
		}
		projected["code-mode catalogue"] = catalogue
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
