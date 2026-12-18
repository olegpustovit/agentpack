package cache

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func writePlugin(t *testing.T, root, harness, name string) {
	t.Helper()
	directory := map[string]string{"claude": ".claude-plugin", "cursor": ".cursor-plugin", "codex": ".codex-plugin"}[harness]
	if err := writeJSON(filepath.Join(root, directory, "plugin.json"), map[string]any{"name": name, "version": "1.0.0"}); err != nil {
		t.Fatal(err)
	}
}

func TestMarketplaceMergesProvidersInDeterministicPriority(t *testing.T) {
	root := filepath.Join(t.TempDir(), "marketplace")
	claude := filepath.Join(root, "providers", "claude", "plugin")
	cursor := filepath.Join(root, "providers", "cursor", "plugin")
	codex := filepath.Join(root, "providers", "codex", "plugin")
	writePlugin(t, claude, "claude", "paddle")
	writePlugin(t, cursor, "cursor", "paddle")
	writePlugin(t, codex, "codex", "paddle")
	for path, body := range map[string]string{
		filepath.Join(claude, "skills", "billing", "SKILL.md"): "# Billing\n",
		filepath.Join(cursor, "skills", "billing", "SKILL.md"): "# Cursor billing\n",
		filepath.Join(codex, "skills", "billing", "SKILL.md"):  "# Codex billing\n",
		filepath.Join(cursor, "rules", "paddle.mdc"):           "# Paddle\n",
		filepath.Join(codex, "assets", "logo.svg"):             "<svg/>\n",
	} {
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if err := writeJSON(filepath.Join(root, ".claude-plugin", "marketplace.json"), map[string]any{"plugins": []any{map[string]any{"name": "paddle", "source": "./providers/claude/plugin"}}}); err != nil {
		t.Fatal(err)
	}
	if err := writeJSON(filepath.Join(root, ".cursor-plugin", "marketplace.json"), map[string]any{"plugins": []any{map[string]any{"name": "paddle", "source": "./providers/cursor/plugin"}}}); err != nil {
		t.Fatal(err)
	}
	if err := writeJSON(filepath.Join(root, ".agents", "plugins", "marketplace.json"), map[string]any{"plugins": []any{map[string]any{"name": "paddle", "source": map[string]any{"source": "local", "path": "./providers/codex/plugin"}}}}); err != nil {
		t.Fatal(err)
	}
	// Cursor's executable mode must disappear when Claude's plain file overlays it.
	for _, path := range []string{"providers/cursor/plugin/skills/billing/SKILL.md", "providers/codex/plugin/assets/logo.svg"} {
		if err := paths.PackageFileMode(filepath.Join(root, path), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	relatives := []string{"providers/codex/plugin", "providers/cursor/plugin", "providers/claude/plugin"}
	probe := t.TempDir()
	checked, err := native.MaterializeMarketplace(root, probe, relatives)
	if mode := os.Getenv("AGENTPACK_TEST_PM_MARKETPLACE"); err != nil || mode != "" && checked != (mode == "native") {
		t.Fatalf("native overlay handled=%v error=%v (mode %q)", checked, err, mode)
	}
	var expected string
	t.Run("forced Go overlay", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_PM", "go")
		baseline := t.TempDir()
		opened, err := os.OpenRoot(root)
		if err != nil {
			t.Fatal(err)
		}
		defer opened.Close()
		for _, source := range relatives {
			if err := copyInside(opened, source, baseline, nil); err != nil {
				t.Fatal(err)
			}
		}
		expected, err = TreeDigest(baseline)
		if err != nil {
			t.Fatal(err)
		}
	})
	if checked {
		if got, err := TreeDigest(probe); err != nil || got != expected {
			t.Fatalf("native overlay digest = %s (%v), want %s", got, err, expected)
		}
	}
	materialized, err := materializeSinglePluginMarketplace(root)
	if err != nil || !materialized {
		t.Fatalf("materializeSinglePluginMarketplace() = %v, %v", materialized, err)
	}
	body, err := os.ReadFile(filepath.Join(root, "skills", "billing", "SKILL.md"))
	if err != nil || string(body) != "# Billing\n" {
		t.Fatalf("portable conflict winner = %q, %v", body, err)
	}
	for _, path := range []string{".claude-plugin/plugin.json", ".cursor-plugin/plugin.json", ".codex-plugin/plugin.json", "rules/paddle.mdc", "assets/logo.svg"} {
		if !paths.IsRegularFile(filepath.Join(root, filepath.FromSlash(path))) {
			t.Fatalf("merged marketplace missing %s", path)
		}
	}
	if hasMarketplaceManifest(root) {
		t.Fatal("marketplace manifests remained after materialization")
	}
	if got, err := TreeDigest(root); err != nil || got != expected {
		t.Fatalf("marketplace digest = %s (%v), want %s", got, err, expected)
	}
}

func TestMarketplaceLinkedAssetsParity(t *testing.T) {
	seed := func(t *testing.T) string {
		root := t.TempDir()
		provider := filepath.Join(root, "demo")
		writePlugin(t, provider, "claude", "demo")
		writeTestFile(t, filepath.Join(root, ".claude-plugin/marketplace.json"), `{"plugins":[{"name":"demo","source":"./demo"}]}`)
		script := filepath.Join(root, "assets", "script.sh")
		writeTestFile(t, script, "#!/bin/sh\n")
		writeTestFile(t, filepath.Join(root, "assets", "café (logo).svg"), "catalog asset")
		if err := paths.PackageFileMode(script, 0o751); err != nil {
			t.Fatal(err)
		}
		for link, target := range map[string]string{
			"assets": "../assets/", "alias": "../assets/.", "script.sh": "assets/script.sh", "dangling": "../missing",
		} {
			marketplaceTestLink(t, target, filepath.Join(provider, link))
		}
		marketplaceTestLink(t, "../demo", filepath.Join(root, "assets", "cycle"))
		target := "../assets/café (logo).svg"
		if runtime.GOOS == "windows" {
			target = "missing/../../assets/café (logo).svg"
		}
		marketplaceTestLink(t, target, filepath.Join(provider, "logo.svg"))
		return root
	}
	root := seed(t)
	destination := t.TempDir()
	handled, err := native.MaterializeMarketplace(root, destination, []string{"demo"})
	if mode := os.Getenv("AGENTPACK_TEST_PM_LINKED_MARKETPLACE"); err != nil || mode != "" && handled != (mode == "native") {
		t.Fatalf("linked assets: handled=%v, error=%v", handled, err)
	}
	digest := func(t *testing.T, path string) string {
		value, err := TreeDigest(path)
		if err != nil {
			t.Fatal(err)
		}
		return value
	}
	var expected, expectedOverlay string
	t.Run("forced Go", func(t *testing.T) {
		t.Setenv("AGENTPACK_IMPL_PM", "go")
		baseline := seed(t)
		if ok, err := materializeSinglePluginMarketplace(baseline); err != nil || !ok {
			t.Fatalf("Go overlay = %v, %v", ok, err)
		}
		expectedOverlay = digest(t, baseline)
		if err := NormalizePluginLayout(baseline); err != nil {
			t.Fatal(err)
		}
		expected = digest(t, baseline)
	})
	if handled {
		if got := digest(t, destination); got != expectedOverlay {
			t.Fatalf("native overlay digest = %s, want %s", got, expectedOverlay)
		}
	} else if entries, err := os.ReadDir(destination); err != nil || len(entries) != 0 {
		t.Fatalf("fallback scratch contains %v (error %v)", entries, err)
	}
	if err := NormalizePluginLayout(root); err != nil {
		t.Fatal(err)
	}
	if got := digest(t, root); got != expected {
		t.Fatalf("normalized marketplace digest = %s, want %s", got, expected)
	}
	for _, relative := range []string{"assets/script.sh", "alias/script.sh", "script.sh"} {
		path := filepath.Join(root, relative)
		info, err := os.Lstat(path)
		if err != nil || !info.Mode().IsRegular() {
			t.Fatalf("materialized %s = %v (error %v)", relative, info, err)
		}
		if executable, err := paths.PackageExecutable(path, info.Mode()); err != nil || !executable {
			t.Fatalf("materialized %s executable = %v (error %v)", relative, executable, err)
		}
	}
	for _, name := range []string{"assets/cycle", "alias/cycle", "dangling"} {
		if _, err := os.Lstat(filepath.Join(root, name)); !os.IsNotExist(err) {
			t.Fatalf("%s should be skipped, got %v", name, err)
		}
	}
	if data, err := os.ReadFile(filepath.Join(root, "logo.svg")); string(data) != "catalog asset" || err != nil {
		t.Fatalf("linked logo = %q, %v", data, err)
	}
}

func TestMarketplaceRefusesLinksLeavingCatalog(t *testing.T) {
	parent := t.TempDir()
	root := filepath.Join(parent, "catalog")
	provider := filepath.Join(root, "demo")
	writePlugin(t, provider, "claude", "demo")
	writeTestFile(t, filepath.Join(root, ".claude-plugin/marketplace.json"), `{"plugins":[{"name":"demo","source":"./demo"}]}`)
	writeTestFile(t, filepath.Join(provider, "kept.txt"), "in the catalog")
	marketplaceTestLink(t, "catalog/demo/kept.txt", filepath.Join(parent, "return-to-catalog"))
	marketplaceTestLink(t, "../../return-to-catalog", filepath.Join(provider, "link"))
	destination := t.TempDir()
	if handled, err := native.MaterializeMarketplace(root, destination, []string{"demo"}); handled || err != nil {
		t.Fatalf("escape: handled=%v, error=%v", handled, err)
	}
	if entries, err := os.ReadDir(destination); err != nil || len(entries) != 0 {
		t.Fatalf("escape modified scratch: %v (error %v)", entries, err)
	}
	if ok, err := materializeSinglePluginMarketplace(root); ok || err == nil || !hasMarketplaceManifest(root) {
		t.Fatalf("escape materialized or altered the catalog: %v, %v", ok, err)
	}
}

func marketplaceTestLink(t testing.TB, target, link string) {
	t.Helper()
	if err := os.Symlink(filepath.FromSlash(target), link); err != nil {
		if runtime.GOOS == "windows" && errors.Is(err, syscall.Errno(1314)) && os.Getenv("AGENTPACK_TEST_PM_LINKED_MARKETPLACE") == "" {
			t.Skip("directory does not permit Windows symlinks")
		}
		t.Fatal(err)
	}
}

func BenchmarkMarketplaceMaterialization(b *testing.B) {
	files := map[string]string{
		".claude-plugin/marketplace.json":   `{"plugins":[{"name":"demo","source":"./claude"}]}`,
		".cursor-plugin/marketplace.json":   `{"plugins":[{"name":"demo","source":"./cursor"}]}`,
		"claude/.claude-plugin/plugin.json": `{"name":"demo"}`,
		"cursor/.cursor-plugin/plugin.json": `{"name":"demo"}`,
	}
	for i := range 12 {
		files[fmt.Sprintf("claude/skills/demo/ref%d.md", i)] = "claude"
		files[fmt.Sprintf("cursor/skills/demo/ref%d.md", i)] = "cursor"
	}
	for _, variant := range []string{"ordinary", "linked"} {
		b.Run(variant, func(b *testing.B) {
			root := filepath.Join(b.TempDir(), "marketplace")
			for b.Loop() {
				b.StopTimer()
				if err := os.RemoveAll(root); err != nil {
					b.Fatal(err)
				}
				fillPrepareFixture(b, root, files)
				if variant == "linked" {
					marketplaceTestLink(b, "skills/demo", filepath.Join(root, "claude", "manual"))
				}
				b.StartTimer()
				if ok, err := materializeSinglePluginMarketplace(root); err != nil || !ok {
					b.Fatalf("materialize = %v, %v", ok, err)
				}
			}
		})
	}
}

func TestMarketplaceSupportsPluginRootAndRejectsTraversal(t *testing.T) {
	t.Run("plugin root", func(t *testing.T) {
		root := filepath.Join(t.TempDir(), "marketplace")
		writePlugin(t, filepath.Join(root, "plugins", "paddle"), "claude", "paddle")
		value := map[string]any{"metadata": map[string]any{"pluginRoot": "./plugins"}, "plugins": []any{map[string]any{"name": "paddle", "source": "paddle"}}}
		if err := writeJSON(filepath.Join(root, ".claude-plugin", "marketplace.json"), value); err != nil {
			t.Fatal(err)
		}
		if ok, err := materializeSinglePluginMarketplace(root); err != nil || !ok {
			t.Fatalf("materialize = %v, %v", ok, err)
		}
	})
	t.Run("traversal", func(t *testing.T) {
		root := filepath.Join(t.TempDir(), "marketplace")
		value := map[string]any{"plugins": []any{map[string]any{"name": "escape", "source": "./../escape"}}}
		if err := writeJSON(filepath.Join(root, ".claude-plugin", "marketplace.json"), value); err != nil {
			t.Fatal(err)
		}
		_, err := materializeSinglePluginMarketplace(root)
		if err == nil || !strings.Contains(err.Error(), "unsafe marketplace source") {
			t.Fatalf("error = %v", err)
		}
	})
}

func TestMarketplaceRejectsMultiplePluginNames(t *testing.T) {
	root := filepath.Join(t.TempDir(), "marketplace")
	for _, name := range []string{"one", "two"} {
		writePlugin(t, filepath.Join(root, "plugins", name), "claude", name)
	}
	value := map[string]any{"plugins": []any{map[string]any{"name": "one", "source": "./plugins/one"}, map[string]any{"name": "two", "source": "./plugins/two"}}}
	if err := writeJSON(filepath.Join(root, ".claude-plugin", "marketplace.json"), value); err != nil {
		t.Fatal(err)
	}
	_, err := materializeSinglePluginMarketplace(root)
	if err == nil || !strings.Contains(err.Error(), "multiple plugins (one, two)") {
		t.Fatalf("error = %v", err)
	}
	if !hasMarketplaceManifest(root) {
		t.Fatal("rejected marketplace was mutated")
	}
}

func TestNormalizeCodexOnlyPluginSynthesizesAllManifestsAndMCP(t *testing.T) {
	root := t.TempDir()
	writePlugin(t, root, "codex", "native-codex")
	if err := os.WriteFile(filepath.Join(root, ".mcp.json"), []byte(`{"mcpServers":{"docs":{"url":"https://example.com"}}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := NormalizePluginLayout(root); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{ClaudePluginManifestPath(root), CursorPluginManifestPath(root), CodexPluginManifestPath(root), filepath.Join(root, "mcp.json")} {
		if !paths.IsRegularFile(path) {
			t.Fatalf("normalization missing %s", path)
		}
	}
}

func TestNormalizeAgentpackManifestOnlySynthesizesAllPluginManifests(t *testing.T) {
	root := t.TempDir()
	manifest := "name = \"pkg-a\"\nversion = \"2.0.0\"\ndescription = \"manifest plugin\"\n\n[dependencies]\n"
	if err := os.WriteFile(filepath.Join(root, "agentpack.toml"), []byte(manifest), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := NormalizePluginLayout(root); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{ClaudePluginManifestPath(root), CursorPluginManifestPath(root), CodexPluginManifestPath(root)} {
		if !paths.IsRegularFile(path) {
			t.Fatalf("normalization missing %s", path)
		}
	}
}

func TestCopyPackageDirToCacheUsesContentAddressedDestination(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	source := t.TempDir()
	if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("# Skill\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	key, commit, destination, _, err := CopyPackageDirToCache(source, "path:"+source)
	if err != nil {
		t.Fatal(err)
	}
	if len(key) != 64 || len(commit) != 40 || filepath.Base(destination) != key {
		t.Fatalf("copy result = %q, %q, %q", key, commit, destination)
	}
	if !paths.IsRegularFile(filepath.Join(destination, "SKILL.md")) {
		t.Fatal("cached SKILL.md missing")
	}
}

func TestOMPOnlyMarketplaceNormalizesWithoutSynthesizingLegacyManifests(t *testing.T) {
	root := t.TempDir()
	writeTestFile(t, filepath.Join(root, ".omp-plugin", "marketplace.json"), `{"name":"omp-market","plugins":[{"name":"demo","source":"./plugins/demo"}]}`)
	writeTestFile(t, filepath.Join(root, "plugins", "demo", ".omp-plugin", "plugin.json"), `{"name":"demo"}`)
	writeTestFile(t, filepath.Join(root, "plugins", "demo", "skills", "demo", "SKILL.md"), "---\nname: demo\ndescription: Demo\n---\nDemo")
	if err := NormalizePluginLayout(root); err != nil {
		t.Fatal(err)
	}
	if !HasPluginManifest(root) {
		t.Fatal("OMP plugin not materialized")
	}
	if _, err := os.Stat(filepath.Join(root, "skills", "demo", "SKILL.md")); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(ClaudePluginManifestPath(root)); !os.IsNotExist(err) {
		t.Fatalf("legacy manifest synthesized: %v", err)
	}
}

func writeJSON(path string, value any) error {
	data, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return fmt.Errorf("encode JSON %s: %w", path, err)
	}
	return writeJSONBytes(path, data)
}
