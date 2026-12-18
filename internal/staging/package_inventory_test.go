package staging

import (
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestNativePackageInventory(t *testing.T) {
	root := t.TempDir()
	writeTree(t, root, map[string]string{
		"core/demo/SKILL.md":         "skill contents",
		"core/demo/.git/skip":        "followed directories exclude .git",
		".claude-plugin/plugin.json": "{\"name\":\"demo\",\"skills\":\"core/demo\"}",
	})
	if _, handled, err := native.PackageInventory(root, "plugin"); err != nil || !handled {
		if err == nil && os.Getenv("AGENTPACK_TEST_PM_REQUIRE_CURRENT") != "1" {
			t.Skip("requires PM ABI 1.31")
		}
		t.Fatalf("native inventory handled=%v error=%v", handled, err)
	}
	if err := os.MkdirAll(filepath.Join(root, ".agents", "skills"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join("..", "..", "core", "demo"), filepath.Join(root, ".agents", "skills", "alias")); err != nil {
		if runtime.GOOS != "windows" {
			t.Fatal(err)
		}
	} else {
		if err := os.Symlink(root, filepath.Join(root, "core", "demo", "cycle")); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(t.TempDir(), filepath.Join(root, "core", "demo", "outside")); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink("absent", filepath.Join(root, "core", "demo", "dangling")); err != nil {
			t.Fatal(err)
		}
		if runtime.GOOS != "windows" {
			for i := 49; i >= 0; i-- {
				target := "SKILL.md"
				if i < 49 {
					target = fmt.Sprintf("chain-%d", i+1)
				}
				if err := os.Symlink(target, filepath.Join(root, "core", "demo", fmt.Sprintf("chain-%d", i))); err != nil {
					t.Fatal(err)
				}
			}
		}
	}
	for _, plugin := range []bool{false, true} {
		got, err := packageFiles(root, "demo", plugin, nil, false)
		if err != nil {
			t.Fatal(err)
		}
		t.Run(map[bool]string{true: "plugin", false: "bare"}[plugin], func(t *testing.T) {
			t.Setenv("AGENTPACK_IMPL_PM", "go")
			want, err := packageFiles(root, "demo", plugin, nil, false)
			if err != nil || !reflect.DeepEqual(got, want) {
				t.Fatalf("native %#v\nGo %#v (%v)", got, want, err)
			}
		})
	}
}
