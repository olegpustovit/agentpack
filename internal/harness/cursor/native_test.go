//go:build (linux || darwin || windows) && (amd64 || arm64)

package cursor

import (
	"fmt"
	"os/exec"
	"path/filepath"
	"reflect"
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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_cursor", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Cursor dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", base.NativeLibraryName(base.Cursor))
	call, unload := base.LoadNativePlan(base.Cursor, path)
	if call == nil {
		t.Fatalf("could not load Cursor dylib at %s", path)
	}
	t.Cleanup(unload)
	for _, op := range []struct {
		id   uint32
		want []string
	}{
		{1, []string{"--workspace", "--force", "--yolo", "--trust"}}, {2, []string{"login", "NO_OPEN_BROWSER=1"}}, {3, []string{"acp"}},
	} {
		if got := call(op.id); !slices.Equal(got, op.want) {
			t.Fatalf("op %d = %q, want %q", op.id, got, op.want)
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_CURSOR", "go")
	for _, kind := range []string{"ask_question", "create_plan", "update_todos", "task", "generate_image", "invalid"} {
		if got := call(4, kind); !slices.Equal(got, []string{cursorExtensionDecision(kind, nativePlan)}) {
			t.Fatalf("extension %s = %q", kind, got)
		}
	}
	goOnly := func(uint32, ...string) []string { return nil }
	old := func(op uint32, args ...string) []string {
		if op >= 5 {
			return nil
		}
		return call(op, args...)
	}
	if got := call(5, "cursor/ask_question", "true"); !slices.Equal(got, []string{"ask_question", "_agentpack/cursor/ask_question"}) {
		t.Fatalf("typed operation: %q", got)
	}
	for _, line := range []string{
		`{"jsonrpc":"2.0","method":"cursor/ask_question","id":99999999999999999999999999,"params":{"choices":["yes","no"]},"extra":true}`,
		`{"method":"cursor/create_plan","id":null,"params":null}`,
		`{"method":"cursor/create_plan","id":66}`,
		`{"method":"cursor/task","params":[1e+60,0.10]}`,
		`{"method":"cursor/update_todos"}`,
		`{"method":"cursor/generate_image","id":"x"}`,
		`{"method":"cursor/internal"}`,
		`{"Method":"cursor/task","PARAMS":{}}`,
		`{"jsonrpc":true,"method":"cursor/task"}`,
		`{"method":"session/update","params":{"update":{"text":"cursor/task"}}}`,
	} {
		frame := []byte(line)
		want := adaptAgentLineWithPlan(frame, goOnly)
		for _, plan := range []func(uint32, ...string) []string{call, old} {
			if got := adaptAgentLineWithPlan(frame, plan); !reflect.DeepEqual(got, want) {
				t.Fatalf("%s: %#v vs %#v", frame, got, want)
			}
		}
	}

}
