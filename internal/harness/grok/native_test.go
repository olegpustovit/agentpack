//go:build (linux || darwin || windows) && (amd64 || arm64)

package grok

import (
	"encoding/json"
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
	for _, line := range []string{
		`{"jsonrpc":"2.0","id":1,"method":"_x.ai/session/update","params":{"sessionId":"s"}}`,
		`{"method":"x.ai/session_notification","params":[]}`,
		`{"method":"_x.ai/authenticate"}`,
		`{"method":"_x.ai/extension"}`,
		`{"method":"session/new","params":{"_meta":{"keep":true}}}`,
		`{"method":"session/load","params":{"_meta":false}}`,
		"broken",
	} {
		input := []byte(line)
		for _, op := range []uint32{4, 5} {
			out := call(op, line)
			if len(out) != 1 {
				t.Fatalf("op %d returned %q", op, out)
			}
			var want []byte
			if op == 4 {
				want = adaptAgentLine(input).Forward
			} else {
				want = withCodeModeProfile(input)
			}
			switch out[0] {
			case "unchanged":
				if !(op == 4 && want == nil || op == 5 && string(want) == line) {
					t.Fatalf("op %d left %s unchanged, Go returned %s", op, line, want)
				}
			case "drop":
				if want == nil || len(want) != 0 {
					t.Fatalf("op %d dropped %s, Go returned %q", op, line, want)
				}
			default:
				var actual, expected any
				if json.Unmarshal([]byte(out[0]), &actual) != nil || json.Unmarshal(want, &expected) != nil || !reflect.DeepEqual(actual, expected) {
					t.Fatalf("op %d on %s returned %s, want %s", op, line, out[0], want)
				}
			}
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_GROK", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_GROK", path)
	if got := base.NativePlanFor(base.Grok)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
