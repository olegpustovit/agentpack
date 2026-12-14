//go:build (linux || darwin || windows) && (amd64 || arm64)

package omp

import (
	"bytes"
	"fmt"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func loadTestOMPPlan(t testing.TB) (func(uint32, ...string) []string, string) {
	t.Helper()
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

	t.Setenv("AGENTPACK_IMPL_HARNESS_OMP", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_OMP", path)
	if got := base.NativePlanFor(base.OMP)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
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
