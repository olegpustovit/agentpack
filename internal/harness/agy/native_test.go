//go:build (linux || darwin || windows) && (amd64 || arm64)

package agy

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"
)

func TestNativeACPArgumentsMatchGo(t *testing.T) {
	cargo, err := exec.LookPath("cargo")
	if err != nil {
		t.Skip("cargo is unavailable")
	}
	version, err := exec.Command(cargo, "--version").Output()
	var major, minor int
	if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
		t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
	}
	target := t.TempDir()
	path := filepath.Join(target, "debug", agyLibraryName())
	t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "")
	t.Setenv("AGENTPACK_LIB_HARNESS_AGY", path)
	if got := findNativePlan(); got != nil {
		t.Fatal("loaded missing Agy library")
	}
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_agy", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build libap_harness_agy: %v\n%s", err, output)
	}
	nativeArgs, unload := loadNativePlan(path)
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
	t.Setenv("AGENTPACK_IMPL_HARNESS_AGY", "go")
	if got := nativePlan(3); got != nil {
		t.Fatalf("forced Go returned native ACP arguments %q", got)
	}
}
