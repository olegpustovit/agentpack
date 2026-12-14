//go:build (linux || darwin || windows) && (amd64 || arm64)

package omp

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

func loadTestOMPPlan(t testing.TB) (func(uint32, ...string) []string, string) {
	t.Helper()
	path := os.Getenv("AGENTPACK_TEST_OMP_LIBRARY")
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
		build := exec.Command(cargo, "build", "-p", "ap_harness_omp", "--release", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build OMP dylib: %v\n%s", err, output)
		}
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_"+string(base.OMP)))
	}
	call, unload := base.LoadNativePlan(base.OMP, path)
	if call == nil {
		t.Fatalf("could not load OMP dylib at %s", path)
	}
	t.Cleanup(unload)
	return call, path
}

func TestNativePlansMatchGo(t *testing.T) {
	call, path := loadTestOMPPlan(t)
	if got := call(1); !slices.Equal(got, []string{"--plugin-dir", "--config", "--yolo"}) {
		t.Fatalf("launch flags = %q", got)
	}
	for _, method := range LoginMethods {
		if got := call(2, method.ID); !slices.Equal(got, []string{"login", "url"}) {
			t.Fatalf("login %s = %q", method.ID, got)
		}
	}
	if got := call(2, "unsupported"); !slices.Equal(got, []string{"invalid"}) {
		t.Fatalf("unsupported login = %q", got)
	}
	if got := call(3); !slices.Equal(got, []string{"acp", "--tools=todo,web_search", "--tools=todo,web_search,task"}) {
		t.Fatalf("ACP flags = %q", got)
	}
	for method, want := range map[string]string{"_session/steering": "steer", "session/prompt": "prompt", "invalid": "unchanged"} {
		if got := call(4, method); !slices.Equal(got, []string{want}) {
			t.Fatalf("method %s = %q, want %s", method, got, want)
		}
	}

	for _, argv := range [][]string{{"terminal", "root", "", "bad"},
		{"acp", "root", "", "false", "unexpected"}, {"terminal", "root", "", "false", "nul\x00argument"},
		{"terminal", "root", "", "false", strings.Repeat("a", 1<<20)}} {
		if got := call(opLaunch, argv...); got != nil {
			t.Fatal("invalid or oversized launch plan was accepted")
		}
	}
	t.Run("release_facade", func(t *testing.T) {
		checkNativeCommands(t, func(op uint32, args ...string) []string {
			result := call(op, args...)
			if result == nil {
				t.Fatalf("release library did not implement op %d", op)
			}
			return result
		})
	})
	t.Run("legacy_facade", func(t *testing.T) {
		legacy := func(op uint32, args ...string) []string {
			if op >= opLaunch {
				return nil
			}
			return call(op, args...)
		}
		if path := os.Getenv("AGENTPACK_TEST_OMP_LEGACY_LIBRARY"); path != "" {
			var unload func()
			legacy, unload = base.LoadNativePlan(base.OMP, path)
			if legacy == nil || legacy(1) == nil || legacy(opLogin, "anthropic") != nil {
				t.Fatal("legacy release did not load")
			}
			t.Cleanup(unload)
		}
		checkNativeCommands(t, legacy)
	})

	t.Setenv("AGENTPACK_IMPL_HARNESS_OMP", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_OMP", path)
	rollback := base.NativePlanFor(base.OMP)
	if got := rollback(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
	t.Run("go_rollback", func(t *testing.T) { checkNativeCommands(t, rollback) })
}

func TestNativeSteeringMetaRewriteMatchesGo(t *testing.T) {
	call, path := loadTestOMPPlan(t)
	for _, tc := range []struct{ text, message, want string }{
		{"true", "true", "text"}, {"true", "false", "text"},
		{"false", "true", "message"}, {"false", "false", "none"},
	} {
		if got := call(opSteeringMetaSource, tc.text, tc.message); !slices.Equal(got, []string{tc.want}) {
			t.Fatalf("source for %s/%s = %q, want %q", tc.text, tc.message, got, tc.want)
		}
	}
	t.Setenv("AGENTPACK_LIB_HARNESS_OMP", path)
	t.Setenv("AGENTPACK_IMPL_HARNESS_OMP", "go")
	rollback := base.NativePlanFor(base.OMP)
	oldLibrary := func(op uint32, args ...string) []string {
		if op >= opSteeringMetaSource {
			return nil
		}
		return call(op, args...)
	}
	for _, steering := range []string{
		`{"text":"preferred","message":"fallback"}`,
		`{"text":"preferred"}`,
		`{"text":"","message":"fallback"}`,
		`{"text":null,"message":"fallback"}`,
		`{"text":42,"message":true}`,
		`{}`,
		`null`,
	} {
		line := fmt.Appendf(nil, `{"jsonrpc":"2.0","id":1,"method":"session/prompt","params":{"sessionId":"s1","prompt":[{"type":"text","text":"original"}],"_meta":{"keep":true,"steering":%s}}}`, steering)
		want := rewriteClientLineWithPlan(line, rollback)
		if got := rewriteClientLineWithPlan(line, call); !bytes.Equal(got, want) {
			t.Errorf("native rewrite for %s = %s, want %s", steering, got, want)
		}
		if got := rewriteClientLineWithPlan(line, oldLibrary); !bytes.Equal(got, want) {
			t.Errorf("older library rewrite for %s = %s, want %s", steering, got, want)
		}
	}
}

func TestNativeTypedSteeringParity(t *testing.T) {
	call, _ := loadTestOMPPlan(t)
	old := func(op uint32, args ...string) []string {
		if op >= 6 {
			return nil
		}
		return call(op, args...)
	}
	goOnly := func(uint32, ...string) []string { return nil }
	if got := call(6, "_session/steering", "false", "true", "false", "false"); !slices.Equal(got, []string{"steering-text"}) {
		t.Fatalf("typed operation: %q", got)
	}
	for _, line := range []string{
		`{"jsonrpc":"2.0","id":"s","method":"_session/steering","params":{"text":"hi","mode":"m","model":"X","_meta":{"steering":true,"keep":4},"extra":true}}`,
		`{"method":"_session/steering","params":{"prompt":[],"_meta":{"steering":true}}}`,
		`{"method":"_session/steering","params":{"prompt":false,"_meta":false}}`,
		`{"method":"session/prompt","params":{"prompt":true,"_meta":{"steering":{"message":"x"}}}}`,
		` {"method":"_session/steering","params":{"text":""}} `,
		` {"method":"session/prompt","params":{"_meta":{}}} `,
		`{"method":`,
	} {
		frame := []byte(line)
		want := rewriteClientLineWithPlan(frame, goOnly)
		for _, plan := range []func(uint32, ...string) []string{call, old} {
			if got := rewriteClientLineWithPlan(frame, plan); !bytes.Equal(got, want) {
				t.Fatalf("%s: %s vs %s", frame, got, want)
			}
		}
	}
}

func BenchmarkNativeSteeringMetaSource(b *testing.B) {
	call, _ := loadTestOMPPlan(b)
	b.ReportAllocs()
	for b.Loop() {
		if got := call(opSteeringMetaSource, "false", "true"); len(got) != 1 || got[0] != "message" {
			b.Fatalf("source = %q", got)
		}
	}
}

func checkNativeCommands(t *testing.T, plan planCall) {
	t.Helper()
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("OMP_PATH", os.Args[0])
	overlay, err := OverlayPath()
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Dir(overlay), 0o755); err != nil {
		t.Fatal(err)
	}
	project := t.TempDir()
	goOnly := func(uint32, ...string) []string { return nil }
	for _, args := range [][]string{nil, {"--", "", "雪"}, {"--config", overlay}} {
		ctx := base.LaunchContext{ProjectRoot: project, Arguments: args, Yolo: len(args) > 0}
		want, _, wantErr := launchWithPlan(ctx, "terminal", goOnly)
		got, finish, err := launchWithPlan(ctx, "terminal", plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Args, want.Args) || got.Dir != want.Dir || got.Env != nil || finish() != nil {
			t.Fatalf("terminal command = %v (%v), Go = %v (%v)", got, err, want, wantErr)
		}
		if args == nil {
			if err := os.WriteFile(overlay, nil, 0o644); err != nil {
				t.Fatal(err)
			}
		}
	}
	for _, ctx := range []base.LaunchContext{
		{ProjectRoot: project, Arguments: []string{"ignored"}},
		{ProjectRoot: project, CodeMode: true, ReplaceSubagents: true},
		{ProjectRoot: project, CodeMode: true, Yolo: true},
	} {
		want, wantErr := acpLaunchWithPlan(ctx, goOnly)
		got, err := acpLaunchWithPlan(ctx, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Cmd.Args, want.Cmd.Args) || got.Finished() != nil {
			t.Fatalf("ACP command = %+v (%v), Go = %+v (%v)", got, err, want, wantErr)
		}
		frame := []byte(`{"method":"_session/steering","params":{"text":"héllo\u0000there","_meta":{"keep":true}}}`)
		if !bytes.Equal(got.Rewrite(frame), want.Rewrite(frame)) {
			t.Fatal("ACP rewrite differs")
		}
	}
	for _, provider := range LoginMethods {
		want, wantErr := loginWithPlan(provider.ID, goOnly)
		got, err := loginWithPlan(provider.ID, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Command.Args, want.Command.Args) || got.Input != want.Input {
			t.Fatalf("login %s = %+v (%v), Go = %+v (%v)", provider.ID, got, err, want, wantErr)
		}
	}
	if _, err := loginWithPlan("unsupported", plan); err == nil {
		t.Fatal("unsupported login provider accepted")
	}
	if runtime.GOOS != "windows" {
		binary := filepath.Join(t.TempDir(), "omp fixture")
		const script = `#!/bin/sh
[ "$#" = 3 ] && [ "$1" = models ] && [ "$2" = --json ] && [ "$3" = --no-extensions ] || exit 2
printf '%s' '{"models":[{"provider":"anthropic"},{"provider":"anthropic"},{"provider":"openrouter"}]}'
`
		if err := os.WriteFile(binary, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
		t.Setenv("OMP_PATH", binary)
		if got := accountWithPlan(context.Background(), plan); !got.Installed || !got.SignedIn || got.Label != "anthropic, openrouter" || got.Error != "" {
			t.Fatalf("account = %+v", got)
		}
	}
}
