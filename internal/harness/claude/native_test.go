//go:build (linux || darwin || windows) && (amd64 || arm64)

package claude

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/mcp"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNativePlansMatchGo(t *testing.T) {
	path := os.Getenv("AGENTPACK_TEST_CLAUDE_LIBRARY")
	if path == "" {
		cargo, err := exec.LookPath("cargo")
		if err != nil {
			t.Skip("cargo is unavailable")
		}
		versionCmd := exec.Command(cargo, "--version")
		versionCmd.Dir = "../../../rustlibs"
		version, err := versionCmd.Output()
		var major, minor int
		if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
			t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
		}
		target := t.TempDir()
		build := exec.Command(cargo, "build", "-p", "ap_harness_claude", "--release", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build Claude dylib: %v\n%s", err, output)
		}
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_claude"))
	}
	call, unload := base.LoadNativePlan(base.Claude, path)
	if call == nil {
		t.Fatalf("could not load Claude dylib at %s", path)
	}
	t.Cleanup(unload)
	for _, op := range []struct {
		id          uint32
		input, want []string
	}{
		{1, nil, []string{"--dangerously-skip-permissions", "--settings", "--plugin-dir"}},
		{2, []string{"console"}, []string{"auth", "login", "--console", "code"}},
		{2, []string{"subscription"}, []string{"auth", "login", "--claudeai", "code"}},
		{3, []string{"session/fork"}, []string{"configure"}},
		{3, []string{"session/prompt"}, []string{"unchanged"}},
		{opTerminal, []string{"false", "0"}, []string{"plan", "--settings", ""}},
		{opLogin, []string{"console"}, []string{"auth", "login", "--console", "code", "BROWSER=true"}},
		{opAuth, []string{"status"}, []string{"auth", "status", "--json"}},
		{opAuth, []string{"logout"}, []string{"auth", "logout"}},
		{opTerminalSession, nil, goTerminalSession[:]},
		{opACPBootstrap, []string{"false"}, []string{claudeACPPackage, "true", "true", "true", "CLAUDE_CODE_EXECUTABLE="}},
		{opACPBootstrap, []string{"true"}, []string{claudeACPPackage, "true", "true", "true", "CLAUDE_CODE_EXECUTABLE=", "CLAUDE_CODE_DISABLE_WORKFLOWS=1"}},
	} {
		if got := call(op.id, op.input...); !slices.Equal(got, op.want) {
			t.Fatalf("op %d %q = %q, want %q", op.id, op.input, got, op.want)
		}
	}
	for _, input := range [][]string{{"maybe", "0"}, {"false", "1"}, {"false", "0", "nul\x00byte"}, {"false", "0", strings.Repeat("a", 1<<20)}} {
		if call(opTerminal, input...) != nil {
			t.Fatal("terminal planner accepted invalid input")
		}
	}
	if call(opTerminalSession, "opaque host session ID") != nil {
		t.Fatal("terminal session policy accepted an input")
	}
	if call(opACPBootstrap, "maybe") != nil {
		t.Fatal("ACP bootstrap accepted an invalid replace-subagents flag")
	}
	t.Run("release_facade", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "")
		t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
		plan := base.NativePlanFor(base.Claude)
		checkClaudeBoundary(t, func(op uint32, args ...string) []string {
			result := plan(op, args...)
			if result == nil || op == opACPEnv {
				t.Fatalf("release library fell back at operation %d", op)
			}
			return result
		})
	})
	t.Run("legacy_facade", func(t *testing.T) {
		legacy := func(op uint32, args ...string) []string {
			if op >= opTerminal {
				return nil
			}
			return call(op, args...)
		}
		if path := os.Getenv("AGENTPACK_TEST_CLAUDE_LEGACY_LIBRARY"); path != "" {
			t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "")
			t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
			legacy = base.NativePlanFor(base.Claude)
			if legacy(1) == nil || legacy(opTerminal, "false", "0") != nil {
				t.Fatal("published ABI 1.0 did not load")
			}
		}
		checkClaudeBoundary(t, legacy)
	})
	if path := os.Getenv("AGENTPACK_TEST_CLAUDE_ABI_1_1_LIBRARY"); path != "" {
		t.Run("abi_1_1_facade", func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "")
			t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
			previous := base.NativePlanFor(base.Claude)
			if previous(opTerminal, "false", "0") == nil || previous(opTerminalSession) != nil {
				t.Fatal("ABI 1.1 did not load at the expected boundary")
			}
			checkClaudeBoundary(t, previous)
		})
	}
	if path := os.Getenv("AGENTPACK_TEST_CLAUDE_ABI_1_2_LIBRARY"); path != "" {
		t.Run("abi_1_2_facade", func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "")
			t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
			previous := base.NativePlanFor(base.Claude)
			if previous(opTerminalSession) == nil || previous(opACPBootstrap, "true") != nil {
				t.Fatal("ABI 1.2 did not load at the expected boundary")
			}
			checkClaudeBoundary(t, previous)
		})
	}
	t.Run("go_rollback", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "go")
		t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
		plan := base.NativePlanFor(base.Claude)
		if got := plan(1); got != nil {
			t.Fatalf("Go rollback returned %q", got)
		}
		checkClaudeBoundary(t, plan)
	})
}

func checkClaudeBoundary(t *testing.T, plan planCall) {
	t.Helper()
	goOnly := func(uint32, ...string) []string { return nil }
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", "") // Suppress macOS Keychain fallback in the fixture.
	t.Setenv("CLAUDE_CODE_DISABLE_WORKFLOWS", "0")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("CLAUDE_CODE_PATH", exe)
	t.Setenv("CLAUDE_CODE_EXECUTABLE", exe)
	ctx := base.LaunchContext{ProjectRoot: t.TempDir(), SessionID: "fixture-state"}
	checkSessionStateHooks(t, plan)
	stage := base.StageContext{ProjectRoot: ctx.ProjectRoot, Mode: ctx.Mode}
	if err := prepare(stage); err != nil {
		t.Fatal(err)
	}
	settings, err := SettingsPath(stage)
	if err != nil {
		t.Fatal(err)
	}
	beforeSettings, err := os.ReadFile(settings)
	if err != nil {
		t.Fatal(err)
	}
	root, err := stagedRoot(stage)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, mcp.CodeServersFile), []byte(`{"claude":{"test.server":{"command":"fixture"}}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	other := filepath.Join(filepath.Dir(root), "extra 雪", ".claude-plugin")
	if err := os.MkdirAll(other, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(other, "plugin.json"), []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	const nativeID = "Claude's resumed session 雪"
	resume := resumeArgsWithPlan(nativeID, plan)
	if !slices.Equal(resume, []string{"--resume", nativeID}) {
		t.Fatalf("terminal resume argv = %q", resume)
	}
	for _, arguments := range [][]string{nil, resume, {"--", "", "雪"}, {"--", "--dangerously-skip-permissions", ""}} {
		for _, yolo := range []bool{false, true} {
			ctx.Yolo, ctx.Arguments = yolo, arguments
			want, _, wantErr := launchWithPlan(ctx, goOnly)
			got, finish, err := launchWithPlan(ctx, plan)
			if err != nil || wantErr != nil || !slices.Equal(got.Args, want.Args) || finish() != nil {
				t.Fatalf("terminal command differs for yolo %v and argv %q: %v, %v", yolo, arguments, err, wantErr)
			}
		}
	}
	if after, err := os.ReadFile(settings); err != nil || !bytes.Equal(after, beforeSettings) {
		t.Fatalf("terminal session hooks changed staged settings: %v", err)
	}
	for _, method := range []string{"claudeai", "console", "unrecognized", ""} {
		want, wantErr := loginWithPlan(method, goOnly)
		got, err := loginWithPlan(method, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Command.Args, want.Command.Args) || !slices.Equal(got.Command.Env, want.Command.Env) || got.Input != want.Input {
			t.Fatalf("login flow differs for %q: %v, %v", method, err, wantErr)
		}
	}
	adapterPath := filepath.Join(t.TempDir(), "claude-acp.cjs")
	if err := os.WriteFile(adapterPath, []byte(claudeACPFixture), 0o600); err != nil {
		t.Fatal(err)
	}
	resolve := func(_ context.Context, spec string) (string, error) {
		if spec != New().ACPAdapter {
			t.Fatalf("ACP resolver requested unrecognized adapter pin %q", spec)
		}
		return adapterPath, nil
	}
	for flags := range 4 {
		ctx.ReplaceSubagents, ctx.CodeMode = flags&1 != 0, flags&2 != 0
		want, wantErr := acpLaunchWithPlan(ctx, resolve, goOnly)
		got, err := acpLaunchWithPlan(ctx, resolve, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Cmd.Args, want.Cmd.Args) || !slices.Equal(got.Cmd.Env, want.Cmd.Env) || !got.QueuesPrompts || !got.Steers {
			t.Fatalf("ACP command differs for flags %d: %v, %v", flags, err, wantErr)
		}
		wantRewrite, wantErr := want.PrepareSession()
		gotRewrite, err := got.PrepareSession()
		if err != nil || wantErr != nil || wantRewrite == nil || gotRewrite == nil {
			t.Fatalf("ACP preparation differs: %v, %v", err, wantErr)
		}
		for _, method := range []string{"session/new", "session/load", "session/resume", "session/fork", "session/prompt", "unknown"} {
			frame := []byte(fmt.Sprintf(`{"jsonrpc":"2.0","id":1,"method":%q,"params":{"_meta":{"keep":true,"claudeCode":{"options":{"plugins":[{"type":"local","path":"other"},{"path":"other"},null],"disallowedTools":["WebSearch"]}}}}}`, method))
			if got, want := gotRewrite(frame), wantRewrite(frame); !bytes.Equal(got, want) {
				t.Errorf("ACP %s flags %d output = %s, want %s", method, flags, got, want)
			}
		}
		malformed := []byte(`{"method":"session/new","params":null}`)
		if !bytes.Equal(gotRewrite(malformed), malformed) {
			t.Error("ACP rewrote null session parameters")
		}
		if ctx.CodeMode && ctx.ReplaceSubagents {
			t.Run("stdio", func(t *testing.T) {
				if _, err := exec.LookPath("node"); err != nil {
					t.Skip("Node.js is unavailable")
				}
				frame := gotRewrite([]byte(`{"jsonrpc":"2.0","id":1,"method":"session/resume","params":{"sessionId":"fixture","cwd":"/test"}}`))
				got.Cmd.Env = append(got.Cmd.Env, "AGENTPACK_TEST_CLAUDE_ACP_EXECUTABLE="+exe)
				got.Cmd.Stdin = bytes.NewReader(frame)
				output, err := got.Cmd.CombinedOutput()
				if err != nil || strings.TrimSpace(string(output)) != `{"jsonrpc":"2.0","id":1,"result":{"sessionId":"fixture"}}` {
					t.Fatalf("Claude ACP fixture returned %q: %v", output, err)
				}
			})
		}
	}
	if runtime.GOOS != "windows" {
		cli := filepath.Join(t.TempDir(), "claude")
		script := `#!/bin/sh
case "$*" in
'auth status --json') printf '%s' '{"loggedIn":true,"email":"fixture@example.invalid"}' ;;
'auth logout') exit 0 ;;
*) exit 2 ;;
esac
`
		if err := os.WriteFile(cli, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
		t.Setenv("CLAUDE_CODE_PATH", cli)
		if got, want := accountWithPlan(t.Context(), plan), accountWithPlan(t.Context(), goOnly); !reflect.DeepEqual(got, want) || !got.SignedIn {
			t.Errorf("account = %+v, want %+v", got, want)
		}
		hasLogout := len(plan(opAuth, "logout")) == 2
		if err := logoutWithPlan(t.Context(), plan); (err == nil) != hasLogout {
			t.Fatalf("Claude logout with native support=%t: %v", hasLogout, err)
		}
	}
}
