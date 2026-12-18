package staging

import (
	"os"
	"path/filepath"
	"sort"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/hooks"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
)

func TestCollectOrdersLayersAndShadowsSkills(t *testing.T) {
	home, project := t.TempDir(), t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	seed := filepath.Join(project, "codex", "hooks.json")
	writeHookFile(t, seed, `{"Stop":[{"type":"command","command":"seed"}]}`)
	plugin := lockfile.Package{Module: "github.com/acme/repo/plugin", Kind: lockfile.PackagePlugin, Owner: "acme", Repo: "repo", Path: "plugin", Commit: strings.Repeat("a", 40), CacheKey: "plugin-key"}
	skill := lockfile.Package{Module: "github.com/acme/repo/plugin/skill", Kind: lockfile.PackageSkill, Owner: "acme", Repo: "repo", Path: "plugin/skill", Commit: plugin.Commit, CacheKey: "skill-key"}
	pluginRoot, _ := cache.EntryDir(plugin.CacheKey)
	writeHookFile(t, filepath.Join(pluginRoot, "hooks", "hooks.json"), nestedCommand("plugin"))
	skillRoot, _ := cache.EntryDir(skill.CacheKey)
	writeHookFile(t, filepath.Join(skillRoot, "hooks", "hooks.json"), nestedCommand("shadowed"))
	writeHookFile(t, filepath.Join(project, ".agents", "hooks", "hooks.json"), nestedCommand("dot"))
	bundle, err := CollectHooks(project, lockfile.PackLock{Packages: []lockfile.Package{skill, plugin}}, []HookSeed{{Target: harness.Codex, Path: seed}}, mode.ImplicitEffective())
	if err != nil {
		t.Fatal(err)
	}
	if len(bundle.Hooks) != 3 {
		t.Fatalf("hooks = %#v", bundle.Hooks)
	}
	want := []hooks.Layer{hooks.SeededNative, hooks.PackPlugin, hooks.DotAgents}
	for index, layer := range want {
		if bundle.Hooks[index].Origin.Layer != layer {
			t.Fatalf("layers = %#v", bundle.Hooks)
		}
	}
	if owned, other := bundle.ForTarget(harness.Codex), bundle.ForTarget(harness.Claude); len(owned.Hooks) != 3 || len(other.Hooks) != 2 {
		t.Fatalf("seeded hooks must stay with their owning target: codex=%d claude=%d", len(owned.Hooks), len(other.Hooks))
	}
}

func TestCollectHonorsSpecificModeSelectors(t *testing.T) {
	home, project := t.TempDir(), t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	pkg := lockfile.Package{Module: "github.com/acme/repo", Kind: lockfile.PackagePlugin, CacheKey: "key"}
	root, _ := cache.EntryDir(pkg.CacheKey)
	writeHookFile(t, filepath.Join(root, "hooks", "hooks.json"), nestedCommand("run"))
	effective, err := mode.NewEffective("minimal", mode.Definition{Base: mode.BaseNone, Enable: []string{"package-path:github.com/acme/repo:hooks/hooks.json"}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	bundle, err := CollectHooks(project, lockfile.PackLock{Packages: []lockfile.Package{pkg}}, nil, effective)
	if err != nil || len(bundle.Hooks) != 1 {
		t.Fatalf("bundle = %#v, %v", bundle, err)
	}
}

func nestedCommand(command string) string {
	return `{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"` + command + `"}]}]}}`
}
func writeHookFile(t *testing.T, path, contents string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(contents), 0o644); err != nil {
		t.Fatal(err)
	}
}

// mksglu/context-mode publishes one hooks file per agent and names two of
// them in its manifests.
func TestCollectReadsEveryHookLocationAndSurvivesABrokenOne(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	pkg := lockfile.Package{Module: "github.com/mksglu/context-mode", Kind: lockfile.PackagePlugin, CacheKey: "context-mode"}
	root, _ := cache.EntryDir(pkg.CacheKey)
	writeHookFile(t, filepath.Join(root, ".claude-plugin", "plugin.json"), `{"name":"context-mode","hooks":{"PostToolUseFailure":[{"hooks":[{"type":"command","command":"inline"}]}]}}`)
	writeHookFile(t, filepath.Join(root, ".cursor-plugin", "plugin.json"), `{"name":"context-mode","hooks":"./hooks/cursor/hooks.json"}`)
	writeHookFile(t, filepath.Join(root, ".codex-plugin", "plugin.json"), `{"name":"context-mode","hooks":["./.codex-plugin/hooks.json","../outside.json"]}`)
	writeHookFile(t, filepath.Join(root, "hooks", "hooks.json"), nestedCommand("claude"))
	writeHookFile(t, filepath.Join(root, "hooks", "cursor", "hooks.json"), `{"version":1,"hooks":{"afterAgentResponse":[{"command":"cursor"}],"stop":[{"command":"cursor-stop"}]}}`)
	writeHookFile(t, filepath.Join(root, ".codex-plugin", "hooks.json"), nestedCommand("codex"))
	broken := lockfile.Package{Module: "github.com/o/broken", Kind: lockfile.PackagePlugin, CacheKey: "broken"}
	brokenRoot, _ := cache.EntryDir(broken.CacheKey)
	writeHookFile(t, filepath.Join(brokenRoot, "hooks", "hooks.json"), `{"hooks":{"Stop":"not a list"}}`)

	bundle, err := CollectHooks(t.TempDir(), lockfile.PackLock{Packages: []lockfile.Package{pkg, broken}}, nil, mode.ImplicitEffective())
	if err != nil {
		t.Fatal(err)
	}
	commands := func(target harness.Target) string {
		var parts []string
		for _, hook := range bundle.ForTarget(target).Hooks {
			parts = append(parts, hook.Handler.Command)
		}
		sort.Strings(parts)
		return strings.Join(parts, " ")
	}
	for target, want := range map[harness.Target]string{
		harness.Claude: "claude inline", harness.Cursor: "cursor cursor-stop", harness.Codex: "codex", harness.OpenCode: "claude inline",
	} {
		if got := commands(target); got != want {
			t.Fatalf("%s runs %q, want %q", target, got, want)
		}
	}
	specs := make(map[string]bool)
	for _, hook := range bundle.Hooks {
		path := hooks.SpecPath(harness.Claude, "/staged", hook)
		if specs[path] {
			t.Fatalf("two hooks of one package share the spec file %s", path)
		}
		specs[path] = true
	}
	var skipped []string
	for _, diagnostic := range bundle.Skipped {
		skipped = append(skipped, diagnostic.Source+": "+diagnostic.Message)
	}
	joined := strings.Join(skipped, "\n")
	for _, part := range []string{"github.com/o/broken", "event groups must be arrays", `"../outside.json" leaves the package`} {
		if !strings.Contains(joined, part) {
			t.Fatalf("skipped lacks %q:\n%s", part, joined)
		}
	}
}

// openai/plugins' figma keeps its hooks in hooks.json at the plugin root and
// declares none in .codex-plugin/plugin.json; Codex reads that file.
func TestCollectReadsACodexPluginsRootHooksFile(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	pkg := lockfile.Package{Module: "github.com/openai/plugins/plugins/figma", Kind: lockfile.PackagePlugin, CacheKey: "figma"}
	root, _ := cache.EntryDir(pkg.CacheKey)
	writeHookFile(t, filepath.Join(root, ".codex-plugin", "plugin.json"), `{"name":"figma","skills":"./skills/"}`)
	writeHookFile(t, filepath.Join(root, "hooks.json"), nestedCommand("figma"))
	bundle, err := CollectHooks(t.TempDir(), lockfile.PackLock{Packages: []lockfile.Package{pkg}}, nil, mode.ImplicitEffective())
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []harness.Target{harness.Claude, harness.Codex, harness.Cursor} {
		hooks := bundle.ForTarget(target).Hooks
		if len(hooks) != 1 || hooks[0].Handler.Command != "figma" {
			t.Fatalf("%s: hooks %+v", target, hooks)
		}
	}
}
