//go:build (linux || darwin || windows) && (amd64 || arm64)

package opencode

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func TestNativePlansMatchGo(t *testing.T) {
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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_opencode", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build OpenCode dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", base.NativeLibraryName(base.OpenCode))
	call, unload := base.LoadNativePlan(base.OpenCode, path)
	if call == nil {
		t.Fatalf("could not load OpenCode dylib at %s", path)
	}
	t.Cleanup(unload)
	for _, op := range []struct {
		id          uint32
		input, want []string
	}{
		{1, nil, []string{"OPENCODE_CONFIG_DIR=", "OPENCODE_CONFIG_CONTENT="}},
		{2, []string{"1"}, []string{"auth", "login", "--provider"}},
		{2, []string{"2"}, []string{"auth", "login"}},
		{3, nil, []string{"acp", childSessionUpdatesMeta}},
		{4, []string{"first", "second", "third", "last"}, []string{"first"}},
		{4, []string{"", "", "third", "last"}, []string{"third"}},
	} {
		if got := call(op.id, op.input...); !slices.Equal(got, op.want) {
			t.Fatalf("op %d %q = %q, want %q", op.id, op.input, got, op.want)
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_OPENCODE", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_OPENCODE", path)
	if got := base.NativePlanFor(base.OpenCode)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
