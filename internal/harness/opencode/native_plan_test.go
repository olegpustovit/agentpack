//go:build (linux || darwin || windows) && (amd64 || arm64)

package opencode

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNativePlansMatchGo(t *testing.T) {
	path := os.Getenv("AGENTPACK_TEST_OPENCODE_LIBRARY")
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
		build := exec.Command(cargo, "build", "-p", "ap_harness_opencode", "--release", "--locked", "--offline", "--target-dir", target)
		build.Dir = versionCmd.Dir
		if output, err := build.CombinedOutput(); err != nil {
			t.Fatalf("build OpenCode dylib: %v\n%s", err, output)
		}
		path = filepath.Join(target, "release", native.CargoLibraryFilename("harness_"+string(base.OpenCode)))
	}
	call, unload := base.LoadNativePlan(base.OpenCode, path)
	if call == nil {
		t.Fatalf("could not load OpenCode dylib at %s", path)
	}
	t.Cleanup(unload)
	for _, op := range []struct {
		id          uint32
		input, want []string
	}{
		{1, nil, []string{"OPENCODE_CONFIG_DIR=", "OPENCODE_CONFIG_CONTENT="}},
		{2, []string{"1"}, []string{"auth", "login", "--provider"}},
		{2, []string{"2"}, []string{"auth", "login"}},
		{3, nil, []string{"acp", childSessionUpdatesMeta}},
		{4, []string{"first", "second", "third", "last"}, []string{"0"}},
		{4, []string{"", "", "third", "last"}, []string{"2"}},
	} {
		if got := call(op.id, op.input...); !slices.Equal(got, op.want) {
			t.Fatalf("op %d %q = %q, want %q", op.id, op.input, got, op.want)
		}
	}
	for _, invalid := range [][]string{{"bad", "true", "true", "true"}, {"2", "bad", "true", "true"}, {"2"}} {
		if result := call(opLaunch, invalid...); result != nil {
			t.Fatalf("invalid launch policy accepted: %q", result)
		}
	}
	if result := call(opLogin, "2", "unknown"); result != nil {
		t.Fatalf("unknown provider accepted: %q", result)
	}
	t.Run("release_facade", func(t *testing.T) {
		checkChildSessionToolGroups(t, call)
		checkOpenCodeBoundary(t, func(op uint32, args ...string) []string {
			result := call(op, args...)
			if result == nil {
				t.Fatalf("release library did not implement op %d", op)
			}
			return result
		})
	})
	t.Run("legacy_facade", func(t *testing.T) {
		legacy := func(op uint32, args ...string) []string {
			if op >= opLaunch {
				return nil
			}
			return call(op, args...)
		}
		if path := os.Getenv("AGENTPACK_TEST_OPENCODE_LEGACY_LIBRARY"); path != "" {
			var unload func()
			legacy, unload = base.LoadNativePlan(base.OpenCode, path)
			if legacy == nil || legacy(1) == nil || legacy(opLogin, "2", "openai") != nil {
				t.Fatal("legacy release did not load")
			}
			t.Cleanup(unload)
		}
		checkOpenCodeBoundary(t, legacy)
	})
	t.Run("no_library", func(t *testing.T) {
		t.Setenv("AGENTPACK_LIB_HARNESS_OPENCODE", filepath.Join(t.TempDir(), "unavailable-library"))
		plan := base.NativePlanFor(base.OpenCode)
		if got := plan(1); got != nil {
			t.Fatalf("Go rollback returned %q", got)
		}
		checkOpenCodeBoundary(t, plan)
	})
}

func checkOpenCodeBoundary(t *testing.T, plan planCall) {
	t.Helper()
	goOnly := func(uint32, ...string) []string { return nil }
	for major := range 3 {
		for bits := range 8 {
			alternate, yolo, codeMode := bits&1 != 0, bits&2 != 0, bits&4 != 0
			if got, want := launchPolicy(major, alternate, yolo, codeMode, plan), launchPolicy(major, alternate, yolo, codeMode, goOnly); got != want {
				t.Errorf("launch policy v%d state %d = %x, want %x", major, bits, got, want)
			}
		}
	}
	for _, major := range []int{-1, 0, 1, 2} {
		for _, method := range LoginMethods {
			if got, want := loginPolicy(major, method.ID, plan), loginPolicy(major, method.ID, goOnly); !slices.Equal(got, want) {
				t.Errorf("login policy v%d for %s = %q, want %q", major, method.ID, got, want)
			}
		}
	}
	frames := []string{
		`{"method":"session/update","params":{"_meta":{"keep":true,"opencode/child-session-updates":[{"groupId":"g\u0000雪","toolCallId":"original"},{"groupedId":"grouped"},{"groupedToolCallId":"call"},{"toolCallId":"last"},true,{}]}}}`,
		`{"method":"session/update","params":{"_meta":{"opencode/child-session-updates":null}}}`,
		`{"method":"session/update","params":{"_meta":{"opencode/child-session-updates":[{},43]}}}`,
		`{"method":"session/update","params":{"_meta":{"keep":true}}}`,
		`{"method":"broken","params":{"_meta":{"opencode/child-session-updates":[]}}}`,
		`{"method":`,
	}
	if result := adaptAgentLineWithMeta([]byte(frames[0]), childSessionUpdatesMeta, goOnly); len(result.Log) != 0 || string(result.Forward) != frames[0] {
		t.Fatalf("child updates without a library = %+v", result)
	}
	for _, frame := range frames[1:] {
		if got, want := adaptAgentLineWithMeta([]byte(frame), childSessionUpdatesMeta, plan), adaptAgentLineWithMeta([]byte(frame), childSessionUpdatesMeta, goOnly); !reflect.DeepEqual(got, want) {
			t.Errorf("ACP adaptation = %+v, want %+v for %s", got, want, frame)
		}
	}
	if runtime.GOOS == "windows" {
		return // The command fixture below is a shell executable.
	}
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("OPENCODE_CONFIG_DIR", "")
	t.Setenv("OPENCODE_CONFIG_CONTENT", `{"skills":{"paths":["user"]},"instructions":["user"],"permission":{"webfetch":"ask"},"timeout":{env:OPENCODE_TEST_TIMEOUT},}`)
	project := t.TempDir()
	ctx := base.LaunchContext{ProjectRoot: project, Arguments: []string{"--", "", "雪"}, Yolo: true, CodeMode: true}
	root, err := StagingDir(project, ctx.Mode.Name())
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, version := range []struct {
		text  string
		major int
	}{{"unknown", 0}, {"1.99.0", 1}, {"opencode v2.1.0", 2}} {
		binary := filepath.Join(t.TempDir(), "opencode")
		script := fmt.Sprintf("#!/bin/sh\nif [ \"$1\" = --version ]; then printf '%%s\\n' %q; exit; fi\n[ \"$*\" = 'auth list --format json' ] || exit 2\nprintf '%%s' '[{\"id\":\"openai\"},{\"id\":\"xai\"}]'\n", version.text)
		if err := os.WriteFile(binary, []byte(script), 0o755); err != nil {
			t.Fatal(err)
		}
		t.Setenv("OPENCODE_PATH", binary)
		config := packConfigPathForMajor(root, version.major)
		if err := os.WriteFile(config, []byte(`{"plugin":["./plugin.js"],"instructions":["pack.md"],"skills":{"paths":["pack"]},"permissions":[],"lsp":{"demo":{}}}`), 0o644); err != nil {
			t.Fatal(err)
		}
		want, _, wantErr := launchWithPlan(ctx, goOnly)
		got, finish, err := launchWithPlan(ctx, plan)
		if err != nil || wantErr != nil || !slices.Equal(got.Args, want.Args) || !slices.Equal(got.Env, want.Env) || finish() != nil {
			t.Fatalf("terminal command for v%d = %v (%v), Go = %v (%v)", version.major, got, err, want, wantErr)
		}
		wantACP, wantErr := acpLaunchWithPlan(ctx, goOnly)
		gotACP, err := acpLaunchWithPlan(ctx, plan)
		if err != nil || wantErr != nil || !slices.Equal(gotACP.Cmd.Args, wantACP.Cmd.Args) || !slices.Equal(gotACP.Cmd.Env, wantACP.Cmd.Env) || gotACP.Finished() != nil {
			t.Fatalf("ACP command for v%d = %v (%v), Go = %v (%v)", version.major, gotACP.Cmd, err, wantACP.Cmd, wantErr)
		}
		for _, frame := range frames {
			if expected := adaptAgentLineWithMeta([]byte(frame), childSessionUpdatesMeta, plan); !reflect.DeepEqual(gotACP.AdaptAgent([]byte(frame)), expected) {
				t.Errorf("ACP launch selected different adaptation for %s", frame)
			}
		}
		for _, method := range LoginMethods {
			want, wantErr := loginWithPlan(method.ID, goOnly)
			got, err := loginWithPlan(method.ID, plan)
			if err != nil || wantErr != nil || !slices.Equal(got.Command.Args, want.Command.Args) || !slices.Equal(got.Answers, want.Answers) || got.Input != want.Input || got.Code != want.Code {
				t.Fatalf("login for v%d %s = %+v (%v), Go = %+v (%v)", version.major, method.ID, got, err, want, wantErr)
			}
		}
		if version.major == 2 {
			if got := accountWithPlan(context.Background(), plan); !got.Installed || !got.SignedIn || got.Label != "openai, xai" || got.Error != "" {
				t.Fatalf("v2 account = %+v", got)
			}
		}
	}
}
