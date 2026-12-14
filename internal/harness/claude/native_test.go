//go:build (linux || darwin || windows) && (amd64 || arm64)

package claude

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_claude", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Claude dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", native.CargoLibraryFilename("harness_"+string(base.Claude)))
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
	} {
		if got := call(op.id, op.input...); !slices.Equal(got, op.want) {
			t.Fatalf("op %d %q = %q, want %q", op.id, op.input, got, op.want)
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_CLAUDE", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_CLAUDE", path)
	if got := base.NativePlanFor(base.Claude)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
