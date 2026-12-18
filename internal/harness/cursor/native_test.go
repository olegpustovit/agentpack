//go:build (linux || darwin || windows) && (amd64 || arm64)

package cursor

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

func loadTestCursorPlan(t *testing.T) (planCall, string) {
	t.Helper()
	path := os.Getenv("AGENTPACK_TEST_CURSOR_LIBRARY")
	if path == "" {
		cargo, err := exec.LookPath("cargo")
		if err != nil {
			t.Skip("cargo is unavailable")
		}
		versionCmd := exec.Command(cargo, "--version")
		versionCmd.Dir = "../../../rustlibs"
		version, err := versionCmd.Output()
		var major, minor int
		if n, _ := fmt.Sscanf(string(version), "cargo %d.%d", &major, &minor); err != nil || n != 2 || major < 1 || major == 1 && minor < 99 {
			t.Skipf("Rust workspace requires Cargo 1.99 or newer (got %q, %v)", version, err)
		}
		target := t.TempDir()
		build := exec.Command(cargo, "build", "-p", "ap_harness_cursor", "--release", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build Cursor dylib: %v\n%s", err, output)
		}
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_"+string(base.Cursor)))
	}
	call, unload := base.LoadNativePlan(base.Cursor, path)
	if call == nil {
		t.Fatalf("could not load Cursor dylib at %s", path)
	}
	t.Cleanup(unload)
	return call, path
}

func TestNativePlansMatchGo(t *testing.T) {
	call, _ := loadTestCursorPlan(t)
	t.Run("staged_bundle", func(t *testing.T) {
		t.Setenv("AGENTPACK_LIB_HARNESS_CURSOR", filepath.Join(t.TempDir(), "unavailable-library"))
		root := t.TempDir()
		pack := filepath.Join(root, "agentpack-bundle")
		if err := writeManifests(root); err != nil {
			t.Fatal(err)
		}
		if err := writeReadme(pack); err != nil {
			t.Fatal(err)
		}
		var want []string
		for _, path := range []string{filepath.Join(root, ".cursor-plugin", "marketplace.json"), filepath.Join(pack, ".cursor-plugin", "plugin.json"), filepath.Join(pack, "README.md")} {
			data, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			want = append(want, string(data))
		}
		if got := call(opStageBundle, "agentpack-bundle"); !slices.Equal(got, want) {
			t.Fatalf("native bundle = %q, want %q", got, want)
		}
	})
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
	t.Setenv("AGENTPACK_LIB_HARNESS_CURSOR", filepath.Join(t.TempDir(), "unavailable-library"))
	rollback := base.NativePlanFor(base.Cursor)
	for _, kind := range []string{"ask_question", "create_plan", "update_todos", "task", "generate_image", "invalid"} {
		if got := call(4, kind); !slices.Equal(got, []string{cursorExtensionDecision(kind, rollback)}) {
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

	for _, args := range [][]string{{"bad", "workspace", "true"}, {"acp", "workspace", "true", "unexpected"}, {"terminal", "workspace", "bad"},
		{"terminal", "workspace", "true", "nul\x00argument"}, {"terminal", "workspace", "false", strings.Repeat("a", 1<<20)}} {
		if result := call(opLaunch, args...); result != nil {
			t.Fatal("invalid or oversized launch was accepted")
		}
	}
	t.Run("release_facade", func(t *testing.T) {
		checkCursorBoundary(t, func(op uint32, args ...string) []string {
			result := call(op, args...)
			if result == nil {
				t.Fatalf("release library did not implement op %d", op)
			}
			return result
		})
	})
	t.Run("legacy_facade", func(t *testing.T) {
		if path := os.Getenv("AGENTPACK_TEST_CURSOR_LEGACY_LIBRARY"); path != "" {
			var unload func()
			old, unload = base.LoadNativePlan(base.Cursor, path)
			if old == nil || old(1) == nil || old(opLogin, "login", "false") != nil {
				t.Fatal("legacy release did not load")
			}
			t.Cleanup(unload)
		}
		checkCursorBoundary(t, old)
	})
	t.Run("no_library", func(t *testing.T) {
		if result := rollback(1); result != nil {
			t.Fatalf("missing library returned native flags %q", result)
		}
		checkCursorBoundary(t, rollback)
	})

}

func checkCursorBoundary(t *testing.T, plan planCall) {
	t.Helper()
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("CURSOR_AGENT_PATH", os.Args[0])
	project := t.TempDir()
	workspace := filepath.Join(project, "checkout 雪")
	goOnly := func(uint32, ...string) []string { return nil }
	for _, ctx := range []base.LaunchContext{
		{ProjectRoot: project},
		{ProjectRoot: project, WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"--print", "--", "", "雪"}},
		{ProjectRoot: project, WorkspaceRoot: workspace, Arguments: []string{"--workspace", "--output-format"}},
		{ProjectRoot: project, WorkspaceRoot: workspace, Yolo: true, Arguments: []string{"--workspace=", "--yolo", "--trust", "--output-format=json"}},
		{ProjectRoot: project, WorkspaceRoot: "--force", Yolo: true, Arguments: []string{"--workspace"}},
		{ProjectRoot: project, WorkspaceRoot: "--print"},
		{ProjectRoot: project, WorkspaceRoot: workspace, Arguments: []string{"--output-format", ""}},
	} {
		want, _, wantErr := launchWithPlan(ctx, "terminal", goOnly)
		got, finish, err := launchWithPlan(ctx, "terminal", plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Args, want.Args) || !slices.Equal(got.Env, want.Env) || finish() != nil {
			t.Fatalf("terminal command = %v (%v), Go = %v (%v)", got, err, want, wantErr)
		}
	}
	for _, codeMode := range []bool{false, true} {
		ctx := base.LaunchContext{ProjectRoot: project, WorkspaceRoot: workspace, CodeMode: codeMode, Yolo: true, Arguments: []string{"--ignored"}}
		want, wantErr := acpLaunchWithPlan(ctx, goOnly)
		got, err := acpLaunchWithPlan(ctx, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Cmd.Args, want.Cmd.Args) || !slices.Equal(got.Cmd.Env, want.Cmd.Env) ||
			got.ClientPermissionBypass != want.ClientPermissionBypass || got.Finished() != nil || (got.Refuse != nil) != codeMode {
			t.Fatalf("ACP command = %+v (%v), Go = %+v (%v)", got, err, want, wantErr)
		}
		if codeMode {
			for _, kind := range []string{"execute", "edit", "delete", "move", "read", "Execute", ""} {
				if got.Refuse(kind, nil) != want.Refuse(kind, nil) {
					t.Errorf("refusal differs for %q", kind)
				}
			}
		}
		detectsRunFailure := len(plan(opRunError, "Error: RetriableError: unavailable")) == 1
		for _, fixture := range []struct {
			text    string
			failure bool
		}{
			{"Error: RetriableError: unavailable", true}, {"prior\nError: X_Error: 雪", true},
			{"Error: Error: no prefix", false}, {"Error: 検索Error: unicode class", false},
			{"Error: FailedError: x\n", false}, {"x Error: FailedError: x", false}, {"Error: RetryError: ", true},
		} {
			frame := fmt.Appendf(nil, `{"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":%q}}}}`, fixture.text)
			wantNotice := detectsRunFailure && fixture.failure
			if actual := got.AdaptAgent(frame); (len(actual.Log) == 1) != wantNotice || actual.Forward != nil {
				t.Errorf("failure notice for %q = %+v, want notice=%t", fixture.text, actual, wantNotice)
			}
		}
	}
	for _, kind := range []string{"login", "logout"} {
		for _, fileStore := range []bool{false, true} {
			if got, want := loginCommandPlan(kind, fileStore, plan), loginCommandPlan(kind, fileStore, goOnly); !slices.Equal(got, want) {
				t.Errorf("%s command with file store %t = %q, want %q", kind, fileStore, got, want)
			}
		}
	}
	got, err := loginWithPlan(plan)
	want, wantErr := loginWithPlan(goOnly)
	if err != nil || wantErr != nil || !slices.Equal(got.Command.Args, want.Command.Args) || !slices.Equal(got.Command.Env, want.Command.Env) || got.Input != want.Input {
		t.Fatalf("login flow = %+v (%v), Go = %+v (%v)", got, err, want, wantErr)
	}
}
