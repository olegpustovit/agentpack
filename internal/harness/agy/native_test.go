//go:build (linux || darwin || windows) && (amd64 || arm64)

package agy

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func TestNativeACPArgumentsMatchGo(t *testing.T) {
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
	path := filepath.Join(target, "debug", base.NativeLibraryName(base.Agy))
	t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "")
	t.Setenv("AGENTPACK_LIB_HARNESS_AGY", path)
	if got := base.FindNativePlan(base.Agy); got != nil {
		t.Fatal("loaded missing Agy library")
	}
	build := exec.Command(cargo, "build", "-p", "ap_harness_agy", "--locked", "--offline", "--target-dir", target)
	build.Dir = versionCmd.Dir
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build libap_harness_agy: %v\n%s", err, output)
	}
	nativeArgs, unload := base.LoadNativePlan(base.Agy, path)
	if nativeArgs == nil {
		t.Fatalf("could not load Agy library at %s", path)
	}
	t.Cleanup(unload)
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
	t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "go")
	if got := nativePlan(3); got != nil {
		t.Fatalf("forced Go returned native ACP arguments %q", got)
	}
}
