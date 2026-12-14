//go:build (linux || darwin || windows) && (amd64 || arm64)

package codex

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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_codex", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Codex dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", native.CargoLibraryFilename("harness_"+string(base.Codex)))
	call, unload := base.LoadNativePlan(base.Codex, path)
	if call == nil {
		t.Fatalf("could not load Codex dylib at %s", path)
	}
	t.Cleanup(unload)
	t.Setenv("AGENTPACK_IMPL_HARNESS_CODEX", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_CODEX", path)
	for _, argv := range [][]string{nil, {"--profile", "local"}, {"exec", "task"}, {"exec", "--yolo"}, {"--dangerously-bypass-approvals-and-sandbox"}} {
		if got, want := call(1, argv...), approvalFlagPosition(argv); !slices.Equal(got, []string{want}) {
			t.Fatalf("approval flag %q = %q, want %s", argv, got, want)
		}
	}
	if got := call(2); !slices.Equal(got, []string{"login", "--device-auth"}) {
		t.Fatalf("login = %q", got)
	}
	for _, name := range []string{"serverOverloaded", "rateLimitExceeded", "internalServerError", "httpConnectionFailed", "responseStreamConnectionFailed", "responseStreamDisconnected", "unknown"} {
		if got, want := call(3, name, ""), retryTitle([]byte(`"`+name+`"`), ""); !slices.Equal(got, []string{want}) {
			t.Fatalf("retry %s = %q, want %s", name, got, want)
		}
	}
	if got, want := call(3, "responseStreamDisconnected", "capacity"), retryTitle(nil, "Selected model is at capacity"); !slices.Equal(got, []string{want}) {
		t.Fatalf("capacity retry = %q, want %s", got, want)
	}
}
