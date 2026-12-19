//go:build linux || darwin

package integration

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func TestRustLaunchGoParity(t *testing.T) {
	testRustLaunchModeGoParity(t, "default")
	t.Run("named_mode", func(t *testing.T) { testRustLaunchModeGoParity(t, "keep-fixture") })
	t.Run("selected_package_path", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "selected-content", false, false, false, false) })
	t.Run("claude_direct_mcp", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "default", true, false, false, false) })
	t.Run("claude_hooks", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "default", false, false, false, true) })
	t.Run("full_mode_hooks", testRustFullModeHooksGoParity)
	t.Run("native_collisions", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "native-collisions", false, false, false, false) })
	t.Run("claude_authored_skills", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "review", false, false, true, false) })
	t.Run("external_definition", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "review", false, true, false, false) })
	t.Run("external_authored_skills", func(t *testing.T) { testRustClaudeLaunchGoParity(t, "review", false, true, true, false) })
	t.Run("strict_contract", testRustStrictContractLaunchGoParity)
	t.Run("legacy_lock", testRustLegacyLockLaunchGoParity)
	t.Run("claude_worker_state", testRustClaudeWorkerStateLaunchGoParity)
	t.Run("claude_extra_bundle", testRustClaudeExtraBundleLaunchGoParity)
	t.Run("agy_hooks", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "default", "agy", "AGENTPACK_RUST_AGY", "AGY_PATH", false, true)
	})
	t.Run("grok_hooks", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "default", "grok", "AGENTPACK_RUST_GROK", "GROK_PATH", false, true)
	})
	t.Run("agy_direct_mcp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "mcp-fixture", "agy", "AGENTPACK_RUST_AGY", "AGY_PATH", true, false)
	})
	t.Run("omp_direct_mcp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "mcp-fixture", "omp", "AGENTPACK_RUST_OMP", "OMP_PATH", true, false)
	})
	t.Run("opencode_direct_mcp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "mcp-fixture", "opencode", "AGENTPACK_RUST_OPENCODE", "OPENCODE_PATH", true, false)
	})
	t.Run("grok_direct_mcp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "mcp-fixture", "grok", "AGENTPACK_RUST_GROK", "GROK_PATH", true, false)
	})
	t.Run("omp_hooks", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "default", "omp", "AGENTPACK_RUST_OMP", "OMP_PATH", false, true)
	})
	t.Run("opencode_hooks", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "default", "opencode", "AGENTPACK_RUST_OPENCODE", "OPENCODE_PATH", false, true)
	})
	t.Run("cursor_hooks", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "default", "cursor", "AGENTPACK_RUST_CURSOR", "CURSOR_AGENT_PATH", false, true)
	})
	t.Run("cursor_direct_mcp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, "mcp-fixture", "cursor", "AGENTPACK_RUST_CURSOR", "CURSOR_AGENT_PATH", true, false)
	})
}

func testRustClaudeExtraBundleLaunchGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	fake := filepath.Join(t.TempDir(), "claude")
	if err := os.WriteFile(fake, []byte(`#!/bin/sh
while [ "$#" -ge 2 ]; do
  if [ "$1" = --plugin-dir ]; then printf '%s' "$2"; exit; fi
  shift
done
exit 1
`), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", fake)
	for _, engine := range []struct{ name, binary string }{{"go", CompiledGoCLI(t)}, {"rust", binary}} {
		t.Run(engine.name, func(t *testing.T) {
			project := t.TempDir()
			if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
				t.Fatal(err)
			}
			launch := func(warm bool) string {
				t.Helper()
				var diagnostics bytes.Buffer
				cmd := exec.CommandContext(t.Context(), engine.binary, "--workspace", project, "--debug", "claude")
				cmd.Stderr = &diagnostics
				out, err := cmd.Output()
				if err != nil || !strings.Contains(diagnostics.String(), fmt.Sprintf("fast-sync=%t", warm)) {
					t.Fatalf("launch warm=%t: %v: %s", warm, err, &diagnostics)
				}
				return string(out)
			}
			bundle := launch(false)
			if reused := launch(true); reused != bundle {
				t.Fatalf("warm launch moved from %q to %q", bundle, reused)
			}
			injected := filepath.Join(filepath.Dir(bundle), "extra", ".claude-plugin")
			if err := os.MkdirAll(injected, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(injected, "plugin.json"), []byte(`{"name":"extra"}`), 0600); err != nil {
				t.Fatal(err)
			}
			if rebuilt := launch(false); rebuilt == bundle {
				t.Fatalf("launch reused generation with an extra plugin bundle: %q", rebuilt)
			}
		})
	}
}

func testRustLegacyLockLaunchGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	goHost := CompiledGoCLI(t)
	write := func(path, contents string, mode os.FileMode) {
		t.Helper()
		if err := os.WriteFile(path, []byte(contents), mode); err != nil {
			t.Fatal(err)
		}
	}
	fake := filepath.Join(t.TempDir(), "claude")
	write(fake, `#!/bin/sh
while [ "$#" -ge 2 ]; do
  if [ "$1" = --plugin-dir ]; then exec cat "$2/skills/fixture/SKILL.md"; fi
  shift
done
exit 1
`, 0700)
	t.Setenv("CLAUDE_CODE_PATH", fake)
	source := t.TempDir()
	const skill = "---\nname: fixture\ndescription: Tests legacy cache staging\n---\nfixture body\n"
	write(filepath.Join(source, "SKILL.md"), skill, 0644)
	key, revision, _, digest, err := cache.CopyPackageDirToCache(source, "fixture:legacy-launch")
	if err != nil {
		t.Fatal(err)
	}
	for _, record := range []struct{ name, digest, warning string }{
		{"absent", "", "1 package(s) in pack.lock have no content hash and are not verified"},
		{"v1", strings.Replace(digest, "sha256-tree-v2:", "sha256-tree-v1:", 1), "pack.lock has v1 content hashes"},
	} {
		t.Run(record.name, func(t *testing.T) {
			for _, engine := range []struct{ name, binary string }{{"go", goHost}, {"rust", binary}} {
				t.Run(engine.name, func(t *testing.T) {
					project := t.TempDir()
					if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
						t.Fatal(err)
					}
					lock := lockfile.EmptyForProject(project)
					lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: lockfile.PackageSkill, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: revision, CacheKey: key, ContentHash: digest}}
					if record.digest == "" {
						lock.Packages[0].ContentHash = ""
					}
					data, err := lock.SaveBytes(project)
					if err != nil {
						t.Fatal(err)
					}
					lockText := strings.Replace(string(data), digest, record.digest, 1)
					lockPath := paths.LockPath(project)
					write(lockPath, lockText, 0644)
					t.Setenv("AGENTPACK_REQUIRE_VERIFIED", "")
					t.Setenv("AGENTPACK_FULL_VERIFY", "")
					invoke := func() (string, string, error) {
						var diagnostics bytes.Buffer
						cmd := exec.CommandContext(t.Context(), engine.binary, "--debug", "--workspace", project, "claude")
						cmd.Stderr = &diagnostics
						out, err := cmd.Output()
						return string(out), diagnostics.String(), err
					}
					for _, stage := range []string{"cold", "warm", "full verification"} {
						if stage == "full verification" {
							t.Setenv("AGENTPACK_FULL_VERIFY", "1")
						}
						out, diagnostics, err := invoke()
						if err != nil || !strings.HasSuffix(out, "fixture body\n") || strings.Count(diagnostics, record.warning) != 1 || !strings.Contains(diagnostics, fmt.Sprintf("fast-sync=%t", stage != "cold")) {
							t.Fatalf("%s launch: %v, output %q, stderr %s", stage, err, out, diagnostics)
						}
					}
					t.Setenv("AGENTPACK_REQUIRE_VERIFIED", "YeS")
					out, diagnostics, err := invoke()
					if err == nil || out != "" || !strings.Contains(diagnostics, "without a content hash (local/fixture) and AGENTPACK_REQUIRE_VERIFIED is set") {
						t.Fatalf("require verified after warm launch: %v, output %q, stderr %s", err, out, diagnostics)
					}
					if after, err := os.ReadFile(lockPath); err != nil || string(after) != lockText {
						t.Fatalf("launch changed pack.lock: %q, %v", after, err)
					}
				})
			}
		})
	}
}

func testRustClaudeWorkerStateLaunchGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	project := t.TempDir()
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	fake := filepath.Join(t.TempDir(), "claude")
	if err := os.WriteFile(fake, []byte("#!/bin/sh\nprintf '%s\\0' \"$@\"\n"), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", fake)
	const session = "session-fixture'quoted"
	t.Setenv("AGENTPACK_SESSION_ID", session)
	if err := os.MkdirAll(filepath.Join(os.Getenv("AGENTPACK_HOME"), "network", "sessions", session), 0700); err != nil {
		t.Fatal(err)
	}
	launch := func(binary string, worker string) map[string]any {
		t.Helper()
		t.Setenv("AGENTPACK_SESSION_WORKER", worker)
		command := exec.CommandContext(t.Context(), binary, "claude", "--workspace", project)
		out, err := command.Output()
		if err != nil {
			t.Fatalf("Claude launch: %v: %s", err, out)
		}
		argv := bytes.Split(out, []byte{0})
		if len(argv) < 3 || string(argv[0]) != "--settings" {
			t.Fatalf("Claude settings argv: %q", argv)
		}
		var settings map[string]any
		canonical, err := filepath.EvalSymlinks(binary)
		if err != nil {
			t.Fatal(err)
		}
		normalize := strings.NewReplacer(binary, "agentpack", canonical, "agentpack")
		if err := json.Unmarshal([]byte(normalize.Replace(string(argv[1]))), &settings); err != nil {
			t.Fatal(err)
		}
		return settings
	}
	goHost := CompiledGoCLI(t)
	want := launch(goHost, "1")
	if got := launch(binary, "1"); !reflect.DeepEqual(got, want) {
		t.Fatalf("Claude worker settings Rust %+v, Go %+v", got, want)
	}
	hooks, _ := want["hooks"].(map[string]any)
	if len(hooks) != 4 {
		t.Fatalf("expected four terminal state events, got %+v", hooks)
	}
	if direct := launch(binary, ""); direct["hooks"] != nil {
		t.Fatalf("per-session hooks leaked into stored settings: %+v", direct)
	}
	recordGoParity(t, "worker-settings.json", []map[string]any{want})
}

func testRustStrictContractLaunchGoParity(t *testing.T) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set candidate PM and Claude libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	goHost := CompiledGoCLI(t)
	project := t.TempDir()
	write := func(relative, contents string) {
		t.Helper()
		path := filepath.Join(project, relative)
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), 0700); err != nil {
			t.Fatal(err)
		}
	}
	write("agentpack.toml", "name = 'strict-fixture'\n")
	write("pack.lock", "lockfile_version = 2\n")
	write(".agents/skills/fixture/SKILL.md", "---\nname: fixture\ndescription: Fixture skill\n---\nFixture body.\n")
	write("claude", "#!/bin/sh\necho launched-fixture\n")
	t.Setenv("CLAUDE_CODE_PATH", filepath.Join(project, "claude"))
	t.Setenv("AGENTPACK_SESSION_WORKER", "1")
	for _, test := range []struct {
		name, requirement, line string
		code                    int
	}{
		{"generated", `{"selector":{"category":"skill","name":"fixture"},"predicate":"present"}`, "launched-fixture", 0},
		{"violated", `{"selector":{"category":"skill","name":"fixture"},"predicate":"absent"}`, "strict launch preflight failed", 3},
		{"unknown", `{"selector":{"category":"skill","name":"fixture","scope":"native_catalog"},"predicate":"present","minimum_evidence":"observed"}`, "strict launch requires fresh observation", 4},
	} {
		t.Run(test.name, func(t *testing.T) {
			write("contract.json", `{"schema_version":1,"requirements":[{"id":"fixture",`+test.requirement[1:]+`]}`)
			for _, executable := range []string{goHost, binary} {
				cmd := exec.CommandContext(t.Context(), executable, "--workspace", project, "--strict-external", "claude")
				output, err := cmd.CombinedOutput()
				code := 0
				if failure, ok := err.(*exec.ExitError); ok {
					code = failure.ExitCode()
				} else if err != nil {
					t.Fatal(err)
				}
				if code != test.code || !strings.Contains(strings.ToLower(string(output)), test.line) || code != 0 && bytes.Contains(output, []byte("launched-fixture")) {
					t.Fatalf("%s exit %d (want %d): %s", filepath.Base(executable), code, test.code, output)
				}
			}
		})
	}
	t.Run("observed", func(t *testing.T) {
		write("contract.json", `{"schema_version":1,"requirements":[{"id":"fixture","selector":{"category":"skill","name":"fixture","scope":"native_catalog"},"predicate":"present","minimum_evidence":"observed"}]}`)
		for i, engine := range []string{goHost, binary} {
			t.Run([]string{"go", "rust"}[i], func(t *testing.T) {
				t.Setenv("AGENTPACK_HOME", t.TempDir())
				t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
				run := func(code int, args ...string) []byte {
					t.Helper()
					command := exec.CommandContext(t.Context(), engine, append([]string{"--workspace", project, "--strict-external"}, args...)...)
					out, err := command.Output()
					if code == 0 && err == nil {
						return out
					}
					if exit, ok := err.(*exec.ExitError); !ok || exit.ExitCode() != code {
						t.Fatalf("expected exit %d: %v: %s", code, err, out)
					}
					if bytes.Contains(out, []byte("launched-fixture")) {
						t.Fatalf("the refused agent ran: %s", out)
					}
					return out
				}
				run(4, "claude")
				var preflight environment.Report
				if err := json.Unmarshal(run(4, "preflight", "--target", "claude", "--json"), &preflight); err != nil {
					t.Fatal(err)
				}
				evidencePath := filepath.Join(t.TempDir(), "catalog.json")
				evidence := []byte("fixture observation\n")
				if err := os.WriteFile(evidencePath, evidence, 0600); err != nil {
					t.Fatal(err)
				}
				receipt := environment.Receipt{
					SchemaVersion: 1, Phase: "probe", ReceiptID: "fixture-receipt", CreatedAt: time.Now().UTC(),
					SourceIdentity: preflight.SourceIdentity, LockDigest: preflight.LockDigest, Mode: preflight.Mode,
					WorkspaceDigest: preflight.WorkspaceDigest, GenerationID: preflight.GenerationID, PolicyDigest: preflight.PolicyDigest,
					Target: preflight.ExpectedTarget, OverallStatus: "ready", Termination: environment.Termination{Status: "completed"},
					Coverage: []environment.CoverageNote{{Category: "skill", Scope: "native_catalog", Completeness: "complete"}},
					Properties: []environment.ObservedProperty{{Category: "skill", Scope: "native_catalog", ArtifactID: "fixture", Property: "presence", Value: true,
						Evidence: environment.EvidenceObserved, EvidenceRef: evidencePath, Method: "fixture catalog", EvidenceDigest: fmt.Sprintf("sha256:%x", sha256.Sum256(evidence))}},
				}
				if _, err := environment.SaveReceipt(project, receipt); err != nil {
					t.Fatal(err)
				}
				if out := run(0, "claude"); !bytes.Contains(out, []byte("launched-fixture")) {
					t.Fatalf("fresh observation did not allow the launch: %s", out)
				}
				if err := os.WriteFile(evidencePath, []byte("changed fixture observation\n"), 0600); err != nil {
					t.Fatal(err)
				}
				run(5, "claude")
			})
		}
	})
	t.Run("overlay_refusal", func(t *testing.T) {
		library := os.Getenv("AGENTPACK_RUST_AGY")
		if library == "" {
			t.Skip("set candidate Antigravity library")
		}
		appendLaunchLibrary(t, binary, "harness_agy", library)
		t.Setenv("AGY_PATH", filepath.Join(project, "claude"))
		for _, engine := range []string{goHost, binary} {
			command := exec.CommandContext(t.Context(), engine, "--workspace", project, "--strict-external", "agy")
			out, err := command.CombinedOutput()
			if exit, ok := err.(*exec.ExitError); !ok || exit.ExitCode() != 1 || !bytes.Contains(out, []byte("overlay")) || bytes.Contains(out, []byte("launched-fixture")) {
				t.Fatalf("%s strict Antigravity launch: %v: %s", filepath.Base(engine), err, out)
			}
		}
		if _, err := os.Lstat(filepath.Join(project, ".agents", "plugins")); !os.IsNotExist(err) {
			t.Fatalf("strict Antigravity launch wrote a workspace overlay: %v", err)
		}
	})
}

func testRustLaunchModeGoParity(t *testing.T, mode string) {
	t.Run("claude", func(t *testing.T) { testRustClaudeLaunchGoParity(t, mode, false, false, false, false) })
	t.Run("codex", func(t *testing.T) { testRustCodexLaunchGoParity(t, mode, false) })
	t.Run("codex_direct_mcp", func(t *testing.T) { testRustCodexLaunchGoParity(t, mode, true) })
	t.Run("cursor", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, mode, "cursor", "AGENTPACK_RUST_CURSOR", "CURSOR_AGENT_PATH", false, false)
	})
	t.Run("opencode", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, mode, "opencode", "AGENTPACK_RUST_OPENCODE", "OPENCODE_PATH", false, false)
	})
	t.Run("grok", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, mode, "grok", "AGENTPACK_RUST_GROK", "GROK_PATH", false, false)
	})
	t.Run("omp", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, mode, "omp", "AGENTPACK_RUST_OMP", "OMP_PATH", false, false)
	})
	t.Run("agy", func(t *testing.T) {
		testRustStagedLaunchGoParity(t, mode, "agy", "AGENTPACK_RUST_AGY", "AGY_PATH", false, false)
	})
}

func testRustClaudeLaunchGoParity(t *testing.T, mode string, directMCP, external, authored, hooks bool) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("set AGENTPACK_RUST_PM and AGENTPACK_RUST_CLAUDE to the candidate libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)

	project, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string, permissions os.FileMode) {
		t.Helper()
		if err := os.WriteFile(path, []byte(contents), permissions); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("AGENTPACK_DOT_AGENTS", "")
	t.Setenv("AGENTPACK_KEEP_ATTRIBUTION", "")
	t.Setenv("AGENTPACK_FULL_VERIFY", "")
	t.Setenv("AGENTPACK_SESSION_WORKER", "")
	fake := filepath.Join(t.TempDir(), "claude")
	const fakeScript = "#!/bin/sh\nprintf '%s\\0' \"$PWD\" \"$@\"\n"
	write(fake, fakeScript, 0700)
	t.Setenv("CLAUDE_CODE_PATH", fake)
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	writeLaunchMode(t, project, mode)
	if directMCP {
		path := paths.ManifestPath(project)
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		write(path, strings.Replace(string(data), "[dependencies]", `
[mcp.servers.fixture]
command = "fixture-server"
type = "stdio"
args = ["fixture", "<argument>"]
env = { EXAMPLE = "<fixture>" }
cwd = "/fixture"

[mcp.servers.disabled]
command = "disabled-server"

[mcp.servers.pinned]
command = "pnpm"
args = ["--silent", "dlx", "@fixture/server@latest", "@fixture/server@latest"]

[mcp.servers.stale]
command = "npx"
args = ["--yes", "@fixture/server@latest"]

[mcp.servers.remote]
url = "http://127.0.0.1:1/sse"
type = "sse"
args = ["<transport-argument>"]
env = { EXAMPLE = "<transport-environment>" }
headers = { X-Fixture = "<fixture>" }

[mcp.servers.oauth]
url = "http://127.0.0.1:1/mcp"
oauth = { client_id = "fixture-client", client_secret = "fixture-private", callback_port = 1222, scopes = ["read", "write"], metadata_url = "http://127.0.0.1:1/metadata" }

[mcp.enabled]
disabled = false

[dependencies]`, 1), 0644)
	}
	lock := lockfile.EmptyForProject(project)
	if directMCP {
		definition, err := manifest.Load(project)
		if err != nil {
			t.Fatal(err)
		}
		lock.MCPServers = []mcp.LockedServer{mcp.Describe("fixture", mcp.Entry{
			Source: mcp.Manifest, Server: definition.MCP.Servers["fixture"],
		})}
		for _, name := range []string{"pinned", "stale"} {
			pin := mcp.Describe(name, mcp.Entry{Source: mcp.Manifest, Server: definition.MCP.Servers[name]})
			pin.Status, pin.Version = mcp.Pinned, "1.2.3"
			if name == "stale" {
				pin.Definition = "sha256:" + strings.Repeat("0", 64)
			}
			lock.MCPServers = append(lock.MCPServers, pin)
		}
	}
	source := t.TempDir()
	skill := filepath.Join(source, "SKILL.md")
	if mode == "selected-content" {
		write(filepath.Join(source, "notes.txt"), "not selected\n", 0644)
	}
	kind := lockfile.PackageSkill
	if hooks {
		kind = lockfile.PackagePlugin
		skill = filepath.Join(source, "skills", "fixture", "SKILL.md")
		for _, dir := range []string{"skills/fixture", "hooks", ".claude-plugin", ".codex-plugin", ".cursor-plugin"} {
			if err := os.MkdirAll(filepath.Join(source, dir), 0700); err != nil {
				t.Fatal(err)
			}
		}
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{
			// Package manifests accept comments and trailing commas.
			"name": "fixture",
			"hooks": ["./hooks/hooks.json","./hooks/other.json","./hooks/other.json","./hooks/malformed.json",{"SessionStart":[{"matcher":"inline","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"]}]}]},],
		}`, 0644)
		write(filepath.Join(source, "hooks", "other.json"), `{"hooks":{"SessionStart":[{"matcher":"declared","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"]}]}]}}`, 0644)
		write(filepath.Join(source, "hooks", "malformed.json"), `{"hooks":{"SessionStart":[{"matcher":"omit-invalid-source","hooks":[{"type":"command","command":"true"}]}],"Stop":null}}`, 0644)
		write(filepath.Join(source, "hooks", "hooks.json"), "{\"hooks\":{\"SessionStart\":[{\"matcher\":\"startup\",\"hooks\":[{\"type\":\"command\",\"command\":\"sh\",\"args\":[\"${PLUGIN_ROOT}/hooks/check.sh\"],\"timeout\":5.0,\"statusMessage\":\"Checking fixture\"},{\"type\":\"prompt\",\"prompt\":\"Check the fixture\",\"model\":\"\"},{\"type\":\"http\",\"url\":\"http://127.0.0.1:1/hook\",\"method\":\"\",\"headers\":{\"X-Fixture\":\"fixture\",\"Ignored\":42},\"body\":{\"fixture\":true}},{\"type\":\"agent\",\"instruction\":\"Review the fixture\",\"agent\":\"\",\"model\":false,\"statusMessage\":\"Working\"}]}]}}", 0644)
		write(filepath.Join(source, ".codex-plugin", "plugin.json"), `{"name":"fixture"}`, 0644)
		write(filepath.Join(source, "hooks.json"), `{"hooks":{"SessionStart":[{"matcher":"codex","hooks":[{"type":"command","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"],"async":true}]}]}}`, 0644)
		write(filepath.Join(source, ".cursor-plugin", "plugin.json"), `{"name":"fixture","hooks":"hooks/flat.json"}`, 0644)
		write(filepath.Join(source, "hooks", "flat.json"), `{"version":1,"hooks":{"afterShellExecution":[{"command":"fixture-must-not-run"}],"sessionStart":[{"matcher":"cursor","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"],"failClosed":true}]}}`, 0644)
		write(filepath.Join(source, "hooks", "check.sh"), `#!/bin/sh
test -x "$PLUGIN_ROOT/hooks/check.sh" &&
test -f "$PLUGIN_ROOT/.claude-plugin/plugin.json" &&
test ! -e "$PLUGIN_ROOT/support-alias" && test ! -L "$PLUGIN_ROOT/support-alias"
`, 0755)
	}
	write(skill, "---\nname: Fixture\ndescription: Tests the launch\n---\nBody\n", 0644)
	key, commit, cached, content, err := cache.CopyPackageDirToCache(source, "fixture:launch")
	if err != nil {
		t.Fatal(err)
	}
	if hooks {
		// A downloaded package can have links that local-source installs omit.
		if err := os.Symlink("hooks/check.sh", filepath.Join(cached, "support-alias")); err != nil {
			t.Fatal(err)
		}
		content, err = cache.TreeDigest(cached)
		if err != nil {
			t.Fatal(err)
		}
	}
	lock.Packages = []lockfile.Package{{Module: "local/fixture", Kind: kind, Owner: "path", Repo: "fixture", URL: cache.FileURL(source), Commit: commit, CacheKey: key, ContentHash: content}}
	var bareKey string
	sources := map[string]string{key: source}
	if hooks {
		bare := t.TempDir()
		if err := os.Mkdir(filepath.Join(bare, "hooks"), 0700); err != nil {
			t.Fatal(err)
		}
		write(filepath.Join(bare, "SKILL.md"), "---\nname: Bare\ndescription: Tests hook layering\n---\nBody\n", 0644)
		write(filepath.Join(bare, "hooks", "hooks.json"), `{"version":1,"hooks":{"sessionStart":[{"matcher":"bare","command":"sh","args":["${PLUGIN_ROOT}/hooks/check.sh"],"failClosed":true}]}}`, 0644)
		write(filepath.Join(bare, "hooks", "check.sh"), "#!/bin/sh\ntest -f \"$PLUGIN_ROOT/SKILL.md\"\n", 0755)
		key, commit, _, content, err := cache.CopyPackageDirToCache(bare, "fixture:bare-hook")
		if err != nil {
			t.Fatal(err)
		}
		bareKey = key
		sources[bareKey] = bare
		lock.Packages = append(lock.Packages, lockfile.Package{Module: "local/bare", Kind: lockfile.PackageSkill, Owner: "path", Repo: "bare", URL: cache.FileURL(bare), Commit: commit, CacheKey: key, ContentHash: content})
	}
	lockData, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	write(paths.LockPath(project), string(lockData), 0644)
	workspace := project
	args := []string{"--debug"}
	if external {
		workspace, err = filepath.EvalSymlinks(t.TempDir())
		if err != nil {
			t.Fatal(err)
		}
		args = append(args, "--env", project, "--strict-external")
	}
	authoredSkill := filepath.Join(workspace, ".agents", "skills", "authored", "SKILL.md")
	authoredCommand := filepath.Join(workspace, ".agents", "commands", "project-check.md")
	backgroundOutput := filepath.Join(workspace, ".agents", ".agentpack-bundle-fixture", "output")
	if authored {
		if err := os.MkdirAll(filepath.Dir(authoredSkill), 0700); err != nil {
			t.Fatal(err)
		}
		write(authoredSkill, "---\nname: authored\ndescription: Tests the authored workspace overlay\n---\nBody\n", 0644)
		if err := os.MkdirAll(filepath.Dir(authoredCommand), 0700); err != nil {
			t.Fatal(err)
		}
		write(authoredCommand, "---\nname: Project check\ndescription: Check project files\n---\nCheck project files.\n", 0644)
		if err := os.Mkdir(filepath.Dir(backgroundOutput), 0700); err != nil {
			t.Fatal(err)
		}
		write(backgroundOutput, "generated by Antigravity staging", 0600)
	}
	nativeSkill := filepath.Join(workspace, ".claude", "skills", "FIXTURE", "SKILL.md")
	if mode == "native-collisions" {
		if err := os.MkdirAll(filepath.Dir(nativeSkill), 0700); err != nil {
			t.Fatal(err)
		}
		write(nativeSkill, "---\nname: Fixture\ndescription: Native project skill\n---\nNative body\n", 0644)
	}
	args = append(args, "claude", "--workspace", workspace, "--mode", mode, "--yolo", "fixture", "--", "--mode=child")
	recording := goParityFixtureDir(t) != ""
	if recording {
		recordFrozenInputs(t, project, os.Getenv("AGENTPACK_HOME"), sources, nil)
		if external {
			recordGoParity(t, "workspace.json", captureStagingReplayTree(t, workspace, "workspace", strings.NewReplacer()))
		}
	}
	var goOut, goErr bytes.Buffer
	runner := cli.NewRunner()
	runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), &goOut, &goErr
	if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
		t.Fatalf("Go launch status %d, %v: %s", code, err, goErr.Bytes())
	}
	goBundle, err := paths.StagingBundleDir(project, mode, "plugins")
	if err != nil {
		t.Fatal(err)
	}
	goStage, _, err := paths.StagingProjectDir(project)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = paths.ReleaseStagingSelections(goStage) })
	wantArgs := bytes.Split(goOut.Bytes(), []byte{0})

	// The same pinned inputs feed two independently published generations.
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	state, err := paths.LaunchSyncStatePath(project, mode, "claude")
	if err != nil {
		t.Fatal(err)
	}
	for _, suffix := range []string{state, filepath.Join(filepath.Dir(state), "materialized-"+paths.ModePathComponent(mode)+"-claude.json")} {
		if err := os.Remove(suffix); err != nil {
			t.Fatal(err)
		}
	}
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
		gotArgs := bytes.Split(out, []byte{0})
		if len(gotArgs) != len(wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		bundle := string(gotArgs[4])
		gotArgs[4] = wantArgs[4]
		if !reflect.DeepEqual(gotArgs, wantArgs) {
			t.Fatalf("Rust argv %q, Go argv %q", gotArgs, wantArgs)
		}
		return bundle
	}
	rustBundle := run(false)
	if authored {
		write(backgroundOutput, "regenerated by Antigravity staging", 0600)
	}
	if warm := run(true); warm != rustBundle {
		t.Fatalf("warm launch used %q, want %q", warm, rustBundle)
	}
	t.Setenv("AGENTPACK_FULL_VERIFY", "1")
	if verified := run(true); verified != rustBundle {
		t.Fatalf("fully verified launch used %q, want %q", verified, rustBundle)
	}
	if hooks {
		type settings struct {
			Hooks map[string][]struct {
				Matcher string
				Hooks   []map[string]any
			}
		}
		var expected settings
		var specs []string
		for _, bundle := range []string{goBundle, rustBundle} {
			file := filepath.Join(bundle, "hooks", "hooks.json")
			data, err := os.ReadFile(file)
			if err != nil {
				t.Fatal(err)
			}
			var rendered settings
			if err := json.Unmarshal(data, &rendered); err != nil {
				t.Fatal(err)
			}
			groups := rendered.Hooks["SessionStart"]
			if len(groups) != 7 || len(rendered.Hooks) != 1 {
				t.Fatalf("incorrect SessionStart groups in %s: %s", file, data)
			}
			for i, want := range []struct{ key, matcher, spec string }{
				{key, "inline", "005-000-000.json"},
				{key, "startup", "000-000-000.json"},
				{key, "startup", ""},
				{key, "startup", ""},
				{key, "startup", ""},
				{key, "declared", "004-000-000.json"},
				{bareKey, "bare", "000-000-000.json"},
			} {
				group := groups[i]
				if group.Matcher != want.matcher || len(group.Hooks) != 1 {
					t.Fatalf("incorrect hook %d in %s: %s", i, file, data)
				}
				if want.spec == "" {
					continue
				}
				command, _ := group.Hooks[0]["command"].(string)
				spec := filepath.Join(bundle, "hooks", "_packages", want.key, "specs", want.spec)
				if bundle == goBundle {
					specs = append(specs, filepath.Join("hooks", "_packages", want.key, "specs", want.spec))
				}
				if !strings.Contains(command, "hook-exec command --target claude --spec ") || !strings.Contains(command, spec) {
					t.Fatalf("hook command does not use staged spec %s: %s", spec, command)
				}
				run := exec.CommandContext(t.Context(), binary, "hook-exec", "command", "--target", "claude", "--spec", spec)
				run.Stdin = strings.NewReader("{}")
				if output, err := run.CombinedOutput(); err != nil {
					t.Fatalf("execute staged hook in %s: %v: %s", bundle, err, output)
				}
				group.Hooks[0]["command"] = "wrapped command"
			}
			if bundle == goBundle {
				expected = rendered
			} else if !reflect.DeepEqual(expected, rendered) {
				t.Fatalf("Claude hook projections differ: Go %+v, Rust %+v", expected, rendered)
			}
		}
		recordGoParity(t, "hooks.json", []settings{expected})
		recordGoParity(t, "hook-specs.json", specs)
	} else {
		wantDigest, err := cache.TreeDigest(goBundle)
		if err != nil {
			t.Fatal(err)
		}
		if got, err := cache.TreeDigest(rustBundle); err != nil || got != wantDigest {
			for _, name := range []string{".mcp.json", "mcp-code-servers.json", "agentpack-settings.json"} {
				left, _ := os.ReadFile(filepath.Join(rustBundle, name))
				right, _ := os.ReadFile(filepath.Join(goBundle, name))
				if !bytes.Equal(left, right) {
					t.Logf("%s: Rust %s; Go %s", name, left, right)
				}
			}
			t.Fatalf("Rust bundle digest %s (%v), Go digest %s", got, err, wantDigest)
		}
	}
	if directMCP {
		data, err := os.ReadFile(filepath.Join(rustBundle, ".mcp.json"))
		if err != nil {
			t.Fatal(err)
		}
		var config struct {
			MCPServers map[string]struct{ Args []string }
		}
		if err := json.Unmarshal(data, &config); err != nil {
			t.Fatal(err)
		}
		for name, want := range map[string][]string{
			"pinned": {"--silent", "dlx", "@fixture/server@1.2.3", "@fixture/server@latest"},
			"stale":  {"--yes", "@fixture/server@latest"},
		} {
			if got := config.MCPServers[name].Args; !reflect.DeepEqual(got, want) {
				t.Errorf("MCP %s args %q, want %q", name, got, want)
			}
		}
		var projection struct {
			Servers map[string]map[string]any `json:"mcpServers"`
		}
		if err := json.Unmarshal(data, &projection); err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(data), "fixture-private") || projection.Servers["oauth"]["type"] != "http" || projection.Servers["remote"]["type"] != "sse" {
			t.Fatalf("Claude remote projection differs: %s", data)
		}
	}
	inventory := func(bundle string) map[string]map[string]map[string]any {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(filepath.Dir(filepath.Dir(bundle)), ".staged.json"))
		if err != nil {
			t.Fatal(err)
		}
		var entries map[string]map[string]map[string]any
		if err := json.Unmarshal(data, &entries); err != nil {
			t.Fatal(err)
		}
		for _, target := range entries {
			for name, fields := range target {
				delete(fields, "mtime")
				if hooks && (name == "hooks/hooks.json" || strings.Contains(name, "/specs/")) {
					// These files embed their generation paths, which the execution fixture checks above.
					delete(fields, "digest")
					delete(fields, "size")
				}
			}
		}
		return entries
	}
	wantInventory := inventory(goBundle)
	if got := inventory(rustBundle); !reflect.DeepEqual(got, wantInventory) {
		t.Fatalf("Rust inventory %v, Go inventory %v", got, wantInventory)
	}
	if recording {
		normalize := strings.NewReplacer(goBundle, "$BUNDLE", project, "$ROOT/project", workspace, "$ROOT/workspace")
		digest, err := cache.TreeDigest(goBundle)
		if err != nil {
			t.Fatal(err)
		}
		recordLaunchObservation(t, normalize, args, wantArgs, fakeScript, "CLAUDE_CODE_PATH", "claude", mode, digest, wantInventory,
			map[string]bool{"authored": authored, "external": external, "hooks": hooks, "direct_mcp": directMCP})
	}
	if authored {
		for _, source := range []string{authoredSkill, authoredCommand} {
			original, err := os.Stat(source)
			if err != nil {
				t.Fatal(err)
			}
			relative, err := filepath.Rel(filepath.Join(workspace, ".agents"), source)
			if err != nil {
				t.Fatal(err)
			}
			linked, err := os.Stat(filepath.Join(rustBundle, relative))
			if err != nil || !os.SameFile(original, linked) {
				t.Fatalf("expected the authored workspace file %s to be hard-linked: %v", relative, err)
			}
		}
		if own := inventory(rustBundle)["claude"]["skills/authored/SKILL.md"]["project"] == true; own == external {
			t.Fatalf("incorrect project ownership for authored skill, external=%t", external)
		}
		t.Setenv("AGENTPACK_DOT_AGENTS", "0")
		if disabled := run(false); disabled == rustBundle {
			t.Fatal("disabling authored overlays reused the old generation")
		} else if _, err := os.Stat(filepath.Join(disabled, "skills", "authored", "SKILL.md")); !os.IsNotExist(err) {
			t.Fatalf("disabled authored overlay still appears in staging: %v", err)
		}
		t.Setenv("AGENTPACK_DOT_AGENTS", "")
		rustBundle = run(false)
	}
	if mode != "default" && !external {
		assertRustPreflightMaterialization(t, binary, project, mode, "claude")
	}
	if mode == "native-collisions" {
		for _, bundle := range []string{goBundle, rustBundle} {
			if _, err := os.Stat(filepath.Join(bundle, "skills", "fixture", "SKILL.md")); !os.IsNotExist(err) {
				t.Fatalf("shadowed skill staged in %s: %v", bundle, err)
			}
		}
		if err := os.Remove(nativeSkill); err != nil {
			t.Fatal(err)
		}
		next := run(false)
		if next == rustBundle {
			t.Fatal("launch reused the generation with a shadowed skill")
		}
		if _, err := os.Stat(filepath.Join(next, "skills", "fixture", "SKILL.md")); err != nil {
			t.Fatalf("removed project skill still shadows the package: %v", err)
		}
		if warm := run(true); warm != next {
			t.Fatalf("warm launch used %q, want %q", warm, next)
		}
	}
	if mode == "selected-content" {
		for _, bundle := range []string{goBundle, rustBundle} {
			if _, err := os.Stat(filepath.Join(bundle, "skills", "fixture", "SKILL.md")); err != nil {
				t.Fatal(err)
			}
			if _, err := os.Stat(filepath.Join(bundle, "skills", "fixture", "notes.txt")); !os.IsNotExist(err) {
				t.Fatalf("unselected package file was staged: %v", err)
			}
		}
		return
	}
	manifestPath := paths.ManifestPath(project)
	data, err := os.ReadFile(manifestPath)
	if err != nil {
		t.Fatal(err)
	}
	newSkill := filepath.Join(project, "replacement")
	if err := os.Mkdir(newSkill, 0755); err != nil {
		t.Fatal(err)
	}
	write(filepath.Join(newSkill, "SKILL.md"), "---\nname: Replacement\ndescription: Tests a changed manifest\n---\nBody\n", 0644)
	write(manifestPath, string(data)+"replacement = { path = 'replacement' }\n", 0644)
	replacement := run(false)
	if replacement == rustBundle {
		t.Fatal("manifest edit reused the previous generation")
	}
	if _, err := os.Stat(filepath.Join(replacement, "skills", "replacement", "SKILL.md")); err != nil {
		t.Fatal(err)
	}
	if warm := run(true); warm != replacement {
		t.Fatal("resolved manifest did not reuse the new generation")
	}
}

func writeLaunchMode(t *testing.T, project, mode string) {
	t.Helper()
	if mode == "default" {
		return
	}
	path := paths.ManifestPath(project)
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	definition := fmt.Sprintf(`[modes.%s]
base = "all"

[dependencies]`, mode)
	if mode == "selected-content" {
		definition = strings.Replace(definition, "[dependencies]", `enable = ["package-path:local/fixture:SKILL.md"]
disable = ["package:local/fixture"]

[dependencies]`, 1)
	}
	if err := os.WriteFile(path, []byte(strings.Replace(string(data), "[dependencies]", definition, 1)), 0644); err != nil {
		t.Fatal(err)
	}
}

func TestRustMCPStagingGoParity(t *testing.T) {
	testRustMCPStagingGoParity(t, false)
	t.Run("scoped_native_bridge", func(t *testing.T) { testRustMCPStagingGoParity(t, true) })
}

func testRustMCPStagingGoParity(t *testing.T, scoped bool) {
	isolateRustLaunchFixture(t)
	host := rustHost(t)
	pm, claude := os.Getenv("AGENTPACK_RUST_PM"), os.Getenv("AGENTPACK_RUST_CLAUDE")
	if pm == "" || claude == "" {
		t.Skip("requires pinned PM and Claude harness libraries")
	}
	binary := installFrozenHost(t, host, pm)
	appendLaunchLibrary(t, binary, "harness_claude", claude)
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_HOME", filepath.Join(root, "agentpack"))
	t.Setenv("AGENTPACK_SESSION_WORKER", "")
	t.Setenv("AGENTPACK_DOT_AGENTS", "")
	write := func(path, contents string, mode os.FileMode) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), mode); err != nil {
			t.Fatal(err)
		}
	}
	project := filepath.Join(root, "workspace")
	fake := filepath.Join(root, "claude")
	write(fake, "#!/bin/sh\nexit 0\n", 0700)
	t.Setenv("CLAUDE_CODE_PATH", fake)
	write(paths.ManifestPath(project), `name = "fixture"
[mcp.servers.direct]
url = "http://127.0.0.1:8080/direct"
type = "sse"
headers = { x-test = "fixture" }
[mcp.servers.override]
url = "http://127.0.0.1:8080/manifest"
[mcp.enabled]
hidden = false
`, 0600)
	write(filepath.Join(project, ".agents", "mcp.json"), `{"override":{"url":"http://127.0.0.1:8080/authored"}}`, 0600)
	plugin := filepath.Join(root, "plugin")
	write(filepath.Join(plugin, ".claude-plugin", "plugin.json"), `{"name":"fixture","mcpServers":["servers.json",{"inline":{"url":"http://127.0.0.1:8080/inline"}}]}`, 0600)
	write(filepath.Join(plugin, "servers.json"), `{"plugin":{"url":"http://127.0.0.1:8080/plugin"},"hidden":{"url":"http://127.0.0.1:8080/hidden"}}`, 0600)
	if scoped {
		write(filepath.Join(project, ".agents", "mcp.json"), "{\n// Authored override\n\"override\":{\"url\":\"http://127.0.0.1:8080/authored\"},\n}\n", 0600)
		write(filepath.Join(plugin, ".omp-plugin", "plugin.json"), `{"name":"fixture","mcpServers":[{"local":{"command":"fixture-program","args":["${PLUGIN_ROOT}/scripts/service.sh"],"cwd":"scripts/..","env":{"CACHE":"${PLUGIN_DATA}"}}},"omp-servers.json"]}`, 0600)
		write(filepath.Join(plugin, "scripts", "service.sh"), "#!/bin/sh\nexit 0\n", 0755)
		write(filepath.Join(plugin, "omp-servers.json"), "{\n// Vendor file before inline settings\n\"local\":{\"command\":\"file-only\"},\n\"inline\":{\"url\":\"http://127.0.0.1:8080/omp\"},\n}\n", 0600)
		write(filepath.Join(plugin, ".mcp.json"), `{"override":{"url":"http://127.0.0.1:8080/replaced"}}`, 0600)
		index, err := paths.MCPCredentialIndexPath()
		if err != nil {
			t.Fatal(err)
		}
		write(index, `{"credentials":[{"id":"fixture-connection","label":"Fixture connection","kind":"oauth","match":"http://127.0.0.1:8080/plugin"}]}`, 0600)
		logins, err := paths.ProjectMCPPluginLoginsPath(project)
		if err != nil {
			t.Fatal(err)
		}
		write(logins, `{"plugin":{"module":"local/plugin","url":"http://127.0.0.1:8080/plugin","credential":"fixture-connection"}}`, 0600)
	} else {
		write(filepath.Join(plugin, ".mcp.json"), `{"override":{"url":"http://127.0.0.1:8080/replaced"},"local":{"command":"fixture-program"}}`, 0600)
	}
	key, commit, _, content, err := cache.CopyPackageDirToCache(plugin, "fixture:connected-launch")
	if err != nil {
		t.Fatal(err)
	}
	lock := lockfile.EmptyForProject(project)
	lock.Packages = []lockfile.Package{{Module: "local/plugin", Kind: lockfile.PackagePlugin, Owner: "path", Repo: "plugin", URL: cache.FileURL(plugin), Commit: commit, CacheKey: key, ContentHash: content}}
	data, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	write(paths.LockPath(project), string(data), 0600)
	if scoped {
		inspect := func(binary string) map[string]environment.ArtifactRecord {
			t.Helper()
			command := exec.CommandContext(t.Context(), binary, "preflight", "--workspace", project, "--target", "claude", "--json")
			out, err := command.Output()
			if err != nil {
				t.Fatalf("%s MCP preflight: %v: %s", filepath.Base(binary), err, out)
			}
			var report environment.Report
			if err := json.Unmarshal(out, &report); err != nil {
				t.Fatal(err)
			}
			records := map[string]environment.ArtifactRecord{}
			for _, record := range report.Artifacts {
				if strings.HasPrefix(record.Kind, "mcp_") || record.Kind == "settings_file" {
					records[record.ID] = record
				}
			}
			return records
		}
		want, got := inspect(CompiledGoCLI(t)), inspect(binary)
		service := "mcp-plugin-file:local/plugin:plugin-roots/" + key[:16] + "/scripts/service.sh"
		if want[service].Properties["mode"] != float64(0755) || want["mcp-file:claude:.mcp.json"].Properties["scope_digest"] == nil || !reflect.DeepEqual(got, want) {
			t.Fatalf("Claude MCP plan Rust %+v, Go %+v", got, want)
		}
	}
	args := []string{"claude", "--workspace", project}
	var want map[string]mcp.CodeServer
	var wantNative map[string]any
	for _, lane := range []string{"go", "rust"} {
		t.Setenv("AGENTPACK_STAGING_ROOT", filepath.Join(root, lane))
		if lane == "go" {
			runner := cli.NewRunner()
			runner.Stdin, runner.Stdout, runner.Stderr = strings.NewReader(""), new(bytes.Buffer), new(bytes.Buffer)
			if code, err := runner.Execute(t.Context(), args); err != nil || code != 0 {
				t.Fatalf("Go launch: %d %v", code, err)
			}
		} else {
			if out, err := exec.CommandContext(t.Context(), binary, args...).CombinedOutput(); err != nil {
				t.Fatalf("Rust launch: %v %s", err, out)
			}
		}
		bundle, err := paths.StagingBundleDir(project, "default", "plugins")
		if err != nil {
			t.Fatal(err)
		}
		raw, err := os.ReadFile(filepath.Join(bundle, mcp.CodeServersFile))
		if err != nil {
			t.Fatal(err)
		}
		var all map[string]map[string]mcp.CodeServer
		if err := json.Unmarshal(raw, &all); err != nil {
			t.Fatal(err)
		}
		catalogue := all["claude"]
		if len(catalogue) != 5 || catalogue["override"].URL != "http://127.0.0.1:8080/authored" || !catalogue["direct"].SSE || catalogue["local"].Command != "fixture-program" || catalogue["inline"].URL != "http://127.0.0.1:8080/inline" {
			t.Fatalf("%s staging yielded %+v", lane, catalogue)
		}
		service := catalogue["local"]
		if scoped {
			pluginRoot, err := paths.StagingPluginRootsDirForMode(project, "default")
			if err != nil {
				t.Fatal(err)
			}
			pluginRoot = filepath.Join(pluginRoot, key[:16])
			dataDir, err := paths.PluginDataDir(project, "local-plugin")
			if err != nil {
				t.Fatal(err)
			}
			expected, statErr := os.Stat(filepath.Join(pluginRoot, "scripts", "service.sh"))
			if len(service.Args) != 1 || statErr != nil || expected.Mode()&0111 == 0 {
				t.Fatalf("%s did not stage the executable MCP package asset: %v", lane, statErr)
			}
			staged, err := os.Stat(service.Args[0])
			cwd, cwdErr := filepath.EvalSymlinks(service.Cwd)
			root, rootErr := filepath.EvalSymlinks(pluginRoot)
			if err != nil || !os.SameFile(staged, expected) || cwdErr != nil || rootErr != nil || cwd != root || service.Env["CACHE"] != dataDir {
				t.Fatalf("%s MCP package paths: %+v (%v, %v, %v)", lane, service, err, cwdErr, rootErr)
			}
		}
		native, err := os.ReadFile(filepath.Join(bundle, ".mcp.json"))
		if err != nil {
			t.Fatal(err)
		}
		if scoped {
			native = bytes.ReplaceAll(native, []byte(service.Args[0]), []byte("plugin-root/scripts/service.sh"))
		}
		var config map[string]any
		if err := json.Unmarshal(native, &config); err != nil {
			t.Fatal(err)
		}
		servers, _ := config["mcpServers"].(map[string]any)
		if servers["local"] == nil || servers["plugin"] == nil || servers["inline"] == nil {
			t.Fatalf("%s native Claude MCP config omitted a plugin server: %v", lane, config)
		}
		if scoped {
			bridge, _ := servers["plugin"].(map[string]any)
			if catalogue["plugin"].Credential != "fixture-connection" || catalogue["plugin"].URL != "http://127.0.0.1:8080/plugin" ||
				!reflect.DeepEqual(bridge["args"], []any{"mcp-bridge", "fixture-connection", "--url", "http://127.0.0.1:8080/plugin"}) {
				t.Fatalf("%s lost the scoped plugin login: native %v, code %v", lane, bridge, catalogue["plugin"])
			}
			bridge["command"] = "agentpack"
			service.Args[0], service.Cwd = "plugin-root/scripts/service.sh", "plugin-root"
			catalogue["local"] = service
		}
		if lane == "go" {
			want = catalogue
			wantNative = config
			if !scoped && goParityFixtureDir(t) != "" {
				paths := strings.NewReplacer(root, "$ROOT")
				files := captureStagingReplayTree(t, project, "workspace", paths)
				files = append(files, captureStagingReplayTree(t, plugin, "plugin", paths)...)
				files = append(files, captureStagingReplayTree(t, filepath.Join(os.Getenv("AGENTPACK_HOME"), "cache", key), filepath.Join("home", "cache", key), paths)...)
				recordGoParity(t, "files.json", files)
				recordGoParity(t, "catalogue.json", []any{catalogue})
			}
		} else if !reflect.DeepEqual(want, catalogue) {
			t.Fatalf("Rust catalogue %+v, Go %+v", catalogue, want)
		} else if !reflect.DeepEqual(wantNative, config) {
			t.Fatalf("Rust native config %+v, Go %+v", config, wantNative)
		}
	}
}
