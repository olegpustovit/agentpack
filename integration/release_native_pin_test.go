package integration

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestInstalledReleaseNativePin(t *testing.T) {
	name, path := os.Getenv("AGENTPACK_TEST_INSTALLED_LIBRARY"), os.Getenv("AGENTPACK_TEST_INSTALLED_LIBRARY_PATH")
	home := os.Getenv("AGENTPACK_TEST_INSTALLED_LIBRARY_HOME")
	if name == "" || path == "" || home == "" {
		t.Skip("set the installed library name, verified path and scratch home")
	}
	t.Setenv("AGENTPACK_HOME", home)
	if !native.FindInstalledLibrary(name, 1, func(candidate string) bool {
		return filepath.Clean(candidate) == filepath.Clean(path)
	}) {
		t.Fatalf("Go loader did not discover %s at the active release pin %s", name, path)
	}
	if name == "pm" {
		t.Setenv("AGENTPACK_LIB_PM", "")
		t.Setenv("AGENTPACK_IMPL_PM", "")
		const emptyTree = "sha256-tree-v2:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
		if digest, err := native.TreeDigest(t.TempDir()); digest != emptyTree || err != nil {
			t.Fatalf("installed PM digest = %q, %v", digest, err)
		}
	}
	if agent, ok := strings.CutPrefix(name, "harness_"); ok {
		suffix := strings.ToUpper(agent)
		t.Setenv("AGENTPACK_LIB_HARNESS_"+suffix, "")
		t.Setenv("AGENTPACK_IMPL_HARNESS_"+suffix, "")
		plan := harness.NativePlanFor(harness.Target(agent))
		if result := plan(1); len(result) == 0 {
			t.Fatal("installed harness did not dispatch op 1")
		}
		t.Setenv("AGENTPACK_IMPL_HARNESS_"+suffix, "go")
		if result := plan(1); result != nil {
			t.Fatal("forced Go still dispatched to the installed harness")
		}
	}
}
