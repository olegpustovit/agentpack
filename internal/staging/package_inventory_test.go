package staging

import (
	"fmt"
	"os"
	"path/filepath"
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
	if _, err := native.PackageInventory(root, "plugin"); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(root, ".agents", "skills"), 0o755); err != nil {
		t.Fatal(err)
	}
	aliasErr := os.Symlink(filepath.Join("..", "..", "core", "demo"), filepath.Join(root, ".agents", "skills", "alias"))
	if aliasErr != nil {
		if runtime.GOOS != "windows" {
			t.Fatal(aliasErr)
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
		got, err := packageFiles(root, "demo", plugin, nil)
		if err != nil {
			t.Fatal(err)
		}
		inventory := make(map[string]string, len(got))
		for _, file := range got {
			inventory[file.Virtual] = file.Real
		}
		const real = "core/demo/SKILL.md"
		if inventory[real] != real || (inventory["skills/demo/SKILL.md"] == real) != plugin {
			t.Fatalf("plugin=%v: unexpected inventory %v", plugin, inventory)
		}
		if aliasErr == nil {
			if inventory[".agents/skills/alias/SKILL.md"] != real || inventory[".agents/skills/alias/.git/skip"] != "" || inventory[".agents/skills/alias/outside"] != "" || inventory[".agents/skills/alias/dangling"] != "" {
				t.Fatalf("linked inventory %v", inventory)
			}
			if runtime.GOOS != "windows" && inventory[".agents/skills/alias/chain-0"] != real {
				t.Fatalf("long link chain missing: %v", inventory)
			}
		}
	}
}
