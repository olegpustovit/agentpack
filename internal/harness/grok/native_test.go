//go:build (linux || darwin || windows) && (amd64 || arm64)

package grok

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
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
		if got := call(fixture.op, fixture.line); fixture.native == "json" {
			if len(got) != 1 || !json.Valid([]byte(got[0])) {
				t.Fatalf("op %d did not return JSON: %q", fixture.op, got)
			}
		} else if fixture.native == "unsupported" {
			if got != nil {
				t.Fatalf("op %d accepted unsupported input: %q", fixture.op, got)
			}
		} else if !slices.Equal(got, []string{fixture.native}) {
			t.Fatalf("op %d = %q, want %s", fixture.op, got, fixture.native)
		}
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
		got, ok := readCommandPlan(call(8, append([]string{home, workspace, strconv.FormatBool(ctx.Yolo)}, ctx.Arguments...)...))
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
	if _, ok := readCommandPlan(call(9, home)); !ok {
		t.Fatal("native login plan unavailable")
	}
	if got := call(8, home, workspace, "false", "not\x00an argument"); got != nil {
		t.Fatalf("native plan accepted a NUL in argv: %q", got)
	}
	if got := call(8, home, workspace, "false", string([]byte{0xff})); got != nil {
		t.Fatalf("native plan accepted non-UTF-8 argv: %q", got)
	}

	t.Setenv("AGENTPACK_IMPL_HARNESS_GROK", "go")
	t.Setenv("AGENTPACK_LIB_HARNESS_GROK", path)
	if got := base.NativePlanFor(base.Grok)(1); got != nil {
		t.Fatalf("Go rollback returned %q", got)
	}
}
