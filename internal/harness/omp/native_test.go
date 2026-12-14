//go:build (linux || darwin || windows) && (amd64 || arm64)

package omp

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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_omp", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build OMP dylib: %v\n%s", err, output)
	}
	path := filepath.Join(target, "debug", base.NativeLibraryName(base.OMP))
	call, unload := base.LoadNativePlan(base.OMP, path)
	if call == nil {
		t.Fatalf("could not load OMP dylib at %s", path)
	}
	t.Cleanup(unload)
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
	for _, line := range []string{
		`{"jsonrpc":"2.0","id":1,"method":"_session/steering","params":{"sessionId":"s","text":"next","_meta":{"steering":true,"keep":true}}}`,
		`{"jsonrpc":"2.0","id":2,"method":"session/prompt","params":{"prompt":[{"type":"text","text":"old"}],"_meta":{"steering":{"message":"next"}}}}`,
		`{"method":"_session/steering","params":{"prompt":[]}}`,
		`{"method":"session/prompt","params":{}}`,
		`{"method":"_session/steering","params":{"text":""}}`,
		"broken",
	} {
		got := call(4, line)
		if len(got) != 1 {
			t.Fatalf("rewrite %s = %q", line, got)
		}
		want := rewriteClientLine([]byte(line))
		if got[0] == "unchanged" {
			if string(want) != line {
				t.Fatalf("native left %s unchanged, Go returned %s", line, want)
			}
			continue
		}
		var actual, expected any
		if json.Unmarshal([]byte(got[0]), &actual) != nil || json.Unmarshal(want, &expected) != nil || !reflect.DeepEqual(actual, expected) {
			t.Fatalf("rewrite %s = %s, want %s", line, got[0], want)
		}
	}
	t.Setenv("AGENTPACK_IMPL_HARNESS_OMP", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_OMP", path)
	if got := base.NativePlanFor(base.OMP)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
