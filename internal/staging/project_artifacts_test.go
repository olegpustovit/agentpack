package staging

import (
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
)

func TestDiscoverProjectArtifacts(t *testing.T) {
	root := t.TempDir()
	write := func(name, contents string, mode os.FileMode) {
		t.Helper()
		file := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(file), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, []byte(contents), mode); err != nil {
			t.Fatal(err)
		}
	}
	write(".claude/skills/build/SKILL.md", "[script](bin/run.sh) and [docs](https://example.test/)", 0o644)
	write(".claude/skills/build/bin/run.sh", "#!/bin/sh\n", 0o755)
	write(".claude/skills/plan/SKILL.md", "<!-- harness-core-link: source=.claude/harness-core/plan.md -->", 0o644)
	write(".claude/commands/ops/check.md", "Claude", 0o644)
	write(".agents/commands/ops/check.md", "Agents", 0o644)
	write(".agents/agents/reviewer.md", "[missing][ref]\n\n[ref]: ../missing.md", 0o644)
	if err := os.Symlink(filepath.FromSlash("../.claude/skills"), filepath.Join(root, ".agents/skills")); err != nil {
		t.Skipf("symlink unavailable: %v", err)
	}
	items, err := DiscoverProjectArtifacts(root)
	if err != nil {
		t.Fatal(err)
	}
	if len(items) != 4 {
		t.Fatalf("got %d items: %+v", len(items), items)
	}
	byID := map[string]ProjectArtifact{}
	for _, item := range items {
		byID[item.ID] = item
	}
	build := byID["skill:build"]
	whole, err := cache.TreeDigest(rootForArtifact(t, build))
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(build.Paths, []string{".claude/skills/build"}) || build.ContentHash != whole || len(build.Blockers) != 0 {
		t.Fatalf("build: %+v", build)
	}
	for id, code := range map[string]string{"skill:plan": "outside_reference", "command:ops/check": "divergent_mirrors", "agent:reviewer": "outside_reference"} {
		item := byID[id]
		if item.ContentHash != "" || !slices.ContainsFunc(item.Blockers, func(b ArtifactBlocker) bool { return b.Code == code }) {
			t.Errorf("%s: %+v", id, item)
		}
	}
}

func rootForArtifact(t *testing.T, item ProjectArtifact) string {
	t.Helper()
	root := t.TempDir()
	for _, file := range item.Files {
		destination := filepath.Join(root, file.Path)
		if err := os.MkdirAll(filepath.Dir(destination), 0o755); err != nil {
			t.Fatal(err)
		}
		mode := os.FileMode(0o644)
		if file.Executable {
			mode = 0o755
		}
		if err := os.WriteFile(destination, file.Data, mode); err != nil {
			t.Fatal(err)
		}
	}
	return root
}
