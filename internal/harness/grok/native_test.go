//go:build (linux || darwin || windows) && (amd64 || arm64)

package grok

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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_grok", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Grok dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", base.NativeLibraryName(base.Grok))
	call, unload := base.LoadNativePlan(base.Grok, path)
	if call == nil {
		t.Fatalf("could not load Grok dylib at %s", path)
	}
	t.Cleanup(unload)
	for _, op := range []struct {
		id   uint32
		want []string
	}{
		{1, []string{"--cwd", "--always-approve"}}, {2, []string{"login", "--device-auth"}}, {3, []string{"agent", "stdio", "grok.com"}},
	} {
		if got := call(op.id); !slices.Equal(got, op.want) {
			t.Fatalf("op %d = %q, want %q", op.id, got, op.want)
		}
	}
	for method, want := range map[string]string{"_x.ai/session/update": "update", "x.ai/session_notification": "update", "_x.ai/authenticate": "unchanged", "_x.ai/extension": "drop", "session/new": "unchanged"} {
		if got := call(4, method); !slices.Equal(got, []string{want}) {
			t.Fatalf("adapt %s = %q, want %s", method, got, want)
		}
	}
	for method, want := range map[string]string{"session/new": "profile", "session/load": "profile", "session/resume": "profile", "session/update": "unchanged"} {
		if got := call(5, method); !slices.Equal(got, []string{want}) {
			t.Fatalf("profile %s = %q, want %s", method, got, want)
		}
	}

	t.Setenv("AGENTPACK_IMPL_HARNESS_GROK", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_GROK", path)
	if got := base.NativePlanFor(base.Grok)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
