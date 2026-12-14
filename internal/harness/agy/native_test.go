//go:build (linux || darwin || windows) && (amd64 || arm64)

package agy

import (
	"context"
	"errors"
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
	"github.com/olegpustovit/agentpack/internal/native"
)

func loadTestNativePlan(t testing.TB) func(uint32, ...string) []string {
	t.Helper()
	path := os.Getenv("AGENTPACK_TEST_AGY_LIBRARY")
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
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_"+string(base.Agy)))
		build := exec.Command(cargo, "build", "--release", "-p", "ap_harness_agy", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build libap_harness_agy: %v\n%s", err, output)
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "")
	t.Setenv("AGENTPACK_LIB_HARNESS_AGY", filepath.Join(t.TempDir(), "missing"))
	if got := base.FindNativePlan(base.Agy); got != nil {
		t.Fatal("loaded missing Agy library")
	}
	t.Setenv("AGENTPACK_LIB_HARNESS_AGY", path)
	nativeArgs, unload := base.LoadNativePlan(base.Agy, path)
	if nativeArgs == nil {
		t.Fatalf("could not load Agy library at %s", path)
	}
	t.Cleanup(unload)
	return nativeArgs
}

func TestNativePlansMatchGo(t *testing.T) {
	nativeArgs := loadTestNativePlan(t)
	for _, codeMode := range []bool{false, true} {
		op := uint32(1)
		if codeMode {
			op = 2
		}
		got, want := nativeArgs(op), acpArguments(codeMode)
		if !slices.Equal(got, want) {
			t.Fatalf("native ACP args (code mode %t) = %q, want %q", codeMode, got, want)
		}
	}
	if got := nativeArgs(3); !slices.Equal(got, loginPlan) {
		t.Fatalf("native login plan = %q, want %q", got, loginPlan)
	}
	for _, argv := range [][]string{nil, {"--add-dir"}, {"--add-dir", ""}, {"--add-dir=/tmp"}, {"--dangerously-skip-permissions"}} {
		for _, mode := range []string{"normal", "yolo"} {
			want := []string{"0", "0"}
			if !base.HasFlagValue(argv, "--add-dir") {
				want[0] = "1"
			}
			if mode == "yolo" && !base.HasAny(argv, "--dangerously-skip-permissions") {
				want[1] = "1"
			}
			if got := nativeArgs(4, append([]string{mode}, argv...)...); !slices.Equal(got, want) {
				t.Fatalf("launch %s %q = %q, want %q", mode, argv, got, want)
			}
		}
	}
	for _, message := range []string{"⚠ Individual quota reached", " \t⚠\nIndividual quota reached for today", " ⚠ Individual quota reached", "⚠ Other quota reached"} {
		want := "0"
		if quotaMessage.MatchString(message) {
			want = "1"
		}
		if got := nativeArgs(5, message); !slices.Equal(got, []string{want}) {
			t.Fatalf("quota %q = %q, want %q", message, got, want)
		}
	}
	if got := nativeArgs(opAccountProbeArgs); !slices.Equal(got, accountProbeArgs) {
		t.Fatalf("native account probe argv = %q, want %q", got, accountProbeArgs)
	}
	for _, fixture := range []struct {
		stdout string
		want   bool
	}{
		{usageSuccessFixture, true},
		{`{"status":"ERROR"}`, false},
		{`{"status":"success"}`, false},
		{`{"status":null}`, false},
		{`{"status":"SUCCESS","command":false}`, false},
		{`{"status":"SUCCESS"} trailing`, false},
	} {
		for name, plan := range map[string]func(uint32, ...string) []string{"native": nativeArgs, "fallback": func(uint32, ...string) []string { return nil }} {
			if got := accountProbeSignedIn(fixture.stdout, plan); got != fixture.want {
				t.Errorf("%s account status for %q = %t, want %t", name, fixture.stdout, got, fixture.want)
			}
		}
	}
	t.Run("release_facade", func(t *testing.T) {
		checkLaunchLoginAndAdapt(t, func(op uint32, args ...string) []string {
			got := nativeArgs(op, args...)
			if got == nil {
				t.Fatalf("release library did not implement op %d", op)
			}
			return got
		})
	})
	for _, args := range [][]string{{"bad", "normal", "workspace"}, {"acp", "bad", "workspace"},
		{"acp", "normal", "workspace", "unexpected"}, {"terminal", "normal", "workspace", "nul\x00argument"},
		{"terminal", "normal", "workspace", strings.Repeat("a", 1<<20)}} {
		if got := nativeArgs(opLaunch, args...); got != nil {
			t.Fatal("invalid or oversized launch plan was accepted")
		}
	}
	if got := nativeArgs(opPromptSteering, "name", "true", "1", "5", "bad", "false"); got != nil {
		t.Fatalf("invalid steering plan was accepted: %q", got)
	}
	t.Run("legacy_facade", func(t *testing.T) {
		legacy := func(op uint32, args ...string) []string {
			if op >= opLaunch {
				return nil
			}
			return nativeArgs(op, args...)
		}
		if path := os.Getenv("AGENTPACK_TEST_AGY_LEGACY_LIBRARY"); path != "" {
			var unload func()
			legacy, unload = base.LoadNativePlan(base.Agy, path)
			if legacy == nil || legacy(1) == nil || legacy(opLogin) != nil {
				t.Fatal("legacy release did not load at ABI 1.0")
			}
			t.Cleanup(unload)
		}
		checkLaunchLoginAndAdapt(t, legacy)
	})
	t.Run("go_rollback", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "go")
		plan := base.NativePlanFor(base.Agy)
		if got := plan(opAccountProbeStatus, "SUCCESS"); got != nil {
			t.Fatalf("forced Go returned a native account decision %q", got)
		}
		checkLaunchLoginAndAdapt(t, plan)
	})
}

func BenchmarkNativeOperations(b *testing.B) {
	plan := loadTestNativePlan(b)
	for _, operation := range []struct {
		name string
		op   uint32
		args []string
		want string
	}{
		{"existing_quota", 5, []string{"⚠ Individual quota reached"}, "1"},
		{"account_status", opAccountProbeStatus, []string{"SUCCESS"}, "1"},
		{"prompt_steering", opPromptSteering, []string{antigravityACPServerName, "false", "1", "5", "0", "false"}, "1"},
		{"code_acp_launch", opLaunch, []string{"code-acp", "yolo", "/w"}, "plan"},
	} {
		b.Run(operation.name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				if got := plan(operation.op, operation.args...); len(got) == 0 || got[0] != operation.want {
					b.Fatalf("unexpected decision %q", got)
				}
			}
		})
	}
}

func checkLaunchLoginAndAdapt(t *testing.T, plan planCall) {
	t.Helper()
	binary := filepath.Join(t.TempDir(), "agy fixture")
	if runtime.GOOS == "windows" {
		binary += ".exe"
	}
	const probe = `#!/bin/sh
[ "$#" = 4 ] && [ "$1" = -p ] && [ "$2" = /usage ] && [ "$3" = --output-format ] && [ "$4" = json ] || exit 2
printf '%s' '{"status":"SUCCESS"}'
`
	if err := os.WriteFile(binary, []byte(probe), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGY_PATH", binary)
	goHarness, libraryHarness := New(), newWithNativePlan(plan)
	workspace := filepath.Join(t.TempDir(), "checkout 雪")
	for _, ctx := range []base.LaunchContext{
		{}, {WorkspaceRoot: workspace, Yolo: true},
		{WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"--add-dir", "--", "", "雪"}},
		{WorkspaceRoot: workspace, Arguments: []string{"--add-dir"}},
		{WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"--add-dir=", "--dangerously-skip-permissions"}},
		{WorkspaceRoot: "--dangerously-skip-permissions", Yolo: true},
	} {
		want, _, wantErr := goHarness.Launch(ctx)
		got, finish, err := libraryHarness.Launch(ctx)
		if err != nil || wantErr != nil || got.Path != want.Path || !slices.Equal(got.Args, want.Args) || finish() != nil {
			t.Fatalf("terminal launch = %v (%v), Go = %v (%v)", got, err, want, wantErr)
		}
	}
	for _, codeMode := range []bool{false, true} {
		ctx := base.LaunchContext{WorkspaceRoot: workspace, Yolo: true, CodeMode: codeMode, Arguments: []string{"ignored"}}
		want, wantErr := goHarness.LaunchACP(ctx)
		got, err := libraryHarness.LaunchACP(ctx)
		if err != nil || wantErr != nil || got.Cmd.Path != want.Cmd.Path || !slices.Equal(got.Cmd.Args, want.Cmd.Args) ||
			got.ClientPermissionBypass != want.ClientPermissionBypass || got.UnpromptedUsageSettle != want.UnpromptedUsageSettle || got.Finished() != nil {
			t.Fatalf("ACP launch = %+v (%v), Go = %+v (%v)", got, err, want, wantErr)
		}
		for _, info := range []base.ACPInitializeInfo{
			{AgentName: antigravityACPServerName, AgentVersion: "1.5.0-rc.1"},
			{AgentName: antigravityACPServerName, AgentVersion: " v1.5+build "},
			{AgentName: antigravityACPServerName, AgentVersion: "1.5.1-rc.1"},
			{AgentName: antigravityACPServerName, AgentVersion: "2.0.0-rc.1"},
			{AgentName: antigravityACPServerName, AgentVersion: "broken"},
			{AgentName: "wrapper", AgentVersion: "1.5.0", CapabilitiesMeta: map[string]any{"antigravity": nil}},
			{AgentName: "other", AgentVersion: "3.0.0"},
		} {
			if got.PromptSteers(info) != want.PromptSteers(info) {
				t.Errorf("steering differs for %+v", info)
			}
		}
		for _, frame := range []string{
			`{"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":" \t⚠ Individual quota reached. A\u0000B\n"}}}}`,
			`{"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":"quota reached elsewhere"}}}}`,
			`{"method":"session/update","params":{"update":{"sessionUpdate":"tool_call","content":{"text":"⚠ Individual quota reached"}}}}`,
			`{"method":"broken","text":"⚠ Individual quota reached"}`,
			`{"method":"session/update","params":"quota reached"`,
		} {
			if actual, expected := got.AdaptAgent([]byte(frame)), want.AdaptAgent([]byte(frame)); !reflect.DeepEqual(actual, expected) {
				t.Errorf("frame adaptation = %+v, want %+v for %s", actual, expected, frame)
			}
		}
	}
	pureGo := func(uint32, ...string) []string { return nil }
	if got, want := readLoginPlan(plan), readLoginPlan(pureGo); !reflect.DeepEqual(got, want) {
		t.Fatalf("login plan = %+v, want %+v", got, want)
	}
	flow, err := startLogin(plan)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(flow.Cleanup)
	if flow.Command.Path != binary || !slices.Equal(flow.Command.Args, []string{binary}) || flow.Input != "url" ||
		!slices.Equal(flow.Answers, []base.LoginAnswer{{Screen: "Select login method", Keys: "\r"}}) {
		t.Fatalf("login flow = %+v", flow)
	}
	if contents, err := os.ReadDir(flow.Command.Dir); len(contents) != 0 || err != nil {
		t.Fatalf("login needs an empty workspace, got %v (%v)", contents, err)
	}
	if runtime.GOOS != "windows" && !flow.Verify(context.Background()) {
		t.Fatal("login did not verify against the fixture's usage report")
	}
	flow.Cleanup()
	if _, err := os.Stat(flow.Command.Dir); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("login workspace persists after cleanup: %v", err)
	}
}
