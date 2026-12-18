//go:build (linux || darwin || windows) && (amd64 || arm64)

package grok

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNativePlansMatchGo(t *testing.T) {
	path := os.Getenv("AGENTPACK_TEST_GROK_LIBRARY")
	if path == "" {
		path = buildNativeTestLibrary(t)
	}
	checkNativePlans(t, path)
}

func buildNativeTestLibrary(t *testing.T) string {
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
	build := exec.Command(cargo, "build", "--manifest-path", "../../../rustlibs/Cargo.toml", "-p", "ap_harness_grok", "--locked", "--offline", "--target-dir", target)
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("build Grok dylib: %v\n%s", err, output)
	}
	return filepath.Join(target, "debug", native.CargoLibraryFilename("harness_"+string(base.Grok)))
}

func checkNativePlans(t *testing.T, path string) {
	t.Helper()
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

	if result := call(10, "session/new"); len(result) != 1 || !json.Valid([]byte(result[0])) {
		t.Fatalf("typed session profile: %q", result)
	}
	for _, c := range []struct{ method, object, want string }{
		{"x.ai/session/update", "true", "session/update"}, {"x.ai/session/update", "false", "drop"},
		{"_x.ai/private", "true", "drop"}, {"x.ai/authenticate", "true", "unchanged"},
	} {
		if got := call(11, c.method, c.object); !slices.Equal(got, []string{c.want}) {
			t.Fatalf("typed adaptation: %q vs %s", got, c.want)
		}
	}
	for op, args := range map[uint32][]string{6: {"{}"}, 7: {"{}"}, 8: {"home", "workspace", "false"}, 9: {"home"}} {
		if got := call(op, args...); got != nil {
			t.Fatalf("retired op %d returned %q", op, got)
		}
	}

	goPlan := func(uint32, ...string) []string { return nil }
	legacyPlan := func(op uint32, args ...string) []string {
		if op >= 6 {
			return nil
		}
		return call(op, args...)
	}
	frames := []struct {
		op           uint32
		line, native string
	}{
		{6, `{"jsonrpc":"2.0","id":66,"method":"x.ai/session/update","params":{"sessionId":"α","update":{"text":"hi\u0000there"}},"extra":true}`, "json"},
		{6, `{"id":null,"method":"_x.ai/session_notification","params":{"nested":[]}}`, "json"},
		{6, `{"method":"x.ai/session/update","params":null}`, "drop"},
		{6, `{"method":"_x.ai/private"}`, "drop"},
		{6, ` {"method":"x.ai/authenticate"} `, "unchanged"},
		{6, `{"result":{}}`, "unchanged"},
		{6, `{"method":`, "unsupported"},
		{7, `{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/w","_meta":{"modelId":"m","agentProfile":"old"}}}`, "json"},
		{7, `{"method":"session/load","params":{"_meta":false}}`, "json"},
		{7, `{"method":"session/resume","params":{}}`, "json"},
		{7, ` {"method":"session/prompt","params":{}} `, "unchanged"},
		{7, `{"method":"session/new","params":[]}`, "unchanged"},
		{7, `{"method":"session/new","params":{"cwd":"\ud800"}}`, "unsupported"},
	}
	for _, fixture := range frames {
		frame := []byte(fixture.line)
		apply := func(plan func(uint32, ...string) []string) []byte {
			if fixture.op == 6 {
				return adaptAgentFrame(frame, plan).Forward
			}
			return rewriteClientFrame(frame, plan)
		}
		want := apply(goPlan)
		for _, plan := range []func(uint32, ...string) []string{call, legacyPlan} {
			got := apply(plan)
			if fixture.native == "json" {
				var a, b any
				if json.Unmarshal(got, &a) != nil || json.Unmarshal(want, &b) != nil || !reflect.DeepEqual(a, b) {
					t.Fatalf("op %d parity mismatch: %s vs %s", fixture.op, got, want)
				}
			} else if (got == nil) != (want == nil) || !bytes.Equal(got, want) {
				t.Fatalf("op %d parity mismatch: %#v vs %#v", fixture.op, got, want)
			}
		}
	}

	home := filepath.Join(t.TempDir(), "Grok login 雪")
	workspace := filepath.Join(t.TempDir(), "checkout space")
	for _, ctx := range []base.LaunchContext{
		{WorkspaceRoot: workspace},
		{WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"agent", "stdio"}},
		{WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"--cwd", "elsewhere", "--always-approve", "--", ""}},
		{WorkspaceRoot: workspace, Arguments: []string{"--cwd="}},
		{WorkspaceRoot: workspace, Arguments: []string{"--cwd"}},
		{WorkspaceRoot: workspace, Arguments: []string{"--", "--cwd", "elsewhere", "雪"}},
	} {
		want := launchCommandPlan(ctx, home, goPlan)
		got, ok := readCommandPlan(call(12, append([]string{home, workspace, strconv.FormatBool(ctx.Yolo)}, ctx.Arguments...)...), 1)
		if !ok || !reflect.DeepEqual(got, want) {
			t.Fatalf("native launch for %#v: %#v vs %#v", ctx.Arguments, got, want)
		}
		if got := launchCommandPlan(ctx, home, legacyPlan); !reflect.DeepEqual(got, want) {
			t.Fatalf("legacy launch: %#v vs %#v", got, want)
		}
	}
	if got, want := loginCommandPlan(home, call), loginCommandPlan(home, goPlan); !reflect.DeepEqual(got, want) {
		t.Fatalf("native login: %#v vs %#v", got, want)
	}
	if _, ok := readCommandPlan(call(13, home), 2); !ok {
		t.Fatal("native login plan unavailable")
	}
	if got := call(12, home, workspace, "false", "not\x00an argument"); got != nil {
		t.Fatalf("native plan accepted a NUL in argv: %q", got)
	}
	if got := call(12, home, workspace, "false", string([]byte{0xff})); got != nil {
		t.Fatalf("native plan accepted non-UTF-8 argv: %q", got)
	}

	if got := call(opACPCommand, home, workspace, "false", "invalid"); got != nil {
		t.Fatalf("ACP command accepted an invalid Code Mode flag: %q", got)
	}
	for _, candidate := range []struct {
		name, path, impl string
		lastOp           uint32
	}{
		{"release", path, "", opACPCommand},
		{"published_abi_1_0", os.Getenv("AGENTPACK_TEST_GROK_LEGACY_LIBRARY"), "", 3},
		{"abi_1_1", os.Getenv("AGENTPACK_TEST_GROK_ABI_1_1_LIBRARY"), "", 13},
		{"forced_go", path, "go", 0},
	} {
		t.Run(candidate.name, func(t *testing.T) {
			if candidate.path == "" {
				t.Skip("rollback library was not provided")
			}
			t.Setenv("AGENTPACK_IMPL_HARNESS_GROK", candidate.impl)
			t.Setenv("AGENTPACK_LIB_HARNESS_GROK", candidate.path)
			plan := base.NativePlanFor(base.Grok)
			switch candidate.lastOp {
			case 0:
				if plan(1) != nil {
					t.Fatal("Go rollback loaded a native library")
				}
			case 3, 13:
				previous := plan(3)
				if candidate.lastOp == 13 {
					previous = plan(13, home)
				}
				if previous == nil || plan(opACPCommand, home, workspace, "false", "true") != nil || plan(opRefuseTool, "server__tool") != nil {
					t.Fatal("rollback library did not load at the expected ABI")
				}
			case opACPCommand:
				nativePlan := plan
				plan = func(op uint32, args ...string) []string {
					result := nativePlan(op, args...)
					if result == nil || op == 3 || op == 12 {
						t.Fatalf("candidate ACP fell back at operation %d", op)
					}
					return result
				}
			}
			for _, codeMode := range []bool{false, true} {
				if codeMode && candidate.lastOp != opACPCommand {
					continue
				}
				mode := "plain"
				if codeMode {
					mode = "code_mode"
				}
				t.Run(mode, func(t *testing.T) {
					checkACPStdio(t, func(ctx base.LaunchContext) (base.ACPLaunch, error) {
						return acpLaunchWithPlan(ctx, plan)
					}, codeMode)
				})
			}
		})
	}
}
