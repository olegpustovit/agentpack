package staging

import (
	"bytes"
	"fmt"
	"log"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/native"
)

func TestCopySupportPreservesExecutableScripts(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Unix permission bits")
	}
	source := filepath.Join(t.TempDir(), "hook.sh")
	destination := filepath.Join(t.TempDir(), "hooks", "hook.sh")
	if err := os.WriteFile(source, []byte("#!/bin/sh\nexit 0\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := copyStagedFile(source, destination); err != nil {
		t.Fatal(err)
	}
	info, err := os.Stat(destination)
	if err != nil || info.Mode().Perm() != 0o755 {
		t.Fatalf("staged executable: %v, %v", info, err)
	}
	if err := os.Chmod(source, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := copyStagedFile(source, destination); err != nil {
		t.Fatal(err)
	}
	info, err = os.Stat(destination)
	if err != nil || info.Mode().Perm() != 0o644 {
		t.Fatalf("staged non-executable: %v, %v", info, err)
	}
}

func TestSkillIsShadowedByContainingPlugin(t *testing.T) {
	skill := lockfile.Package{Owner: "o", Repo: "r", Commit: "c", Path: "plugin/skills/x"}
	plugin := lockfile.Package{Kind: lockfile.PackagePlugin, Owner: "o", Repo: "r", Commit: "c", Path: "plugin", CacheKey: "key"}
	if !skillIsShadowed(skill, []lockfile.Package{plugin}) {
		t.Fatal("skill should be shadowed")
	}
	plugin.Commit = "other"
	if skillIsShadowed(skill, []lockfile.Package{plugin}) {
		t.Fatal("different commit shadowed")
	}
}

func TestPackOverlayParity(t *testing.T) {
	t.Setenv("AGENTPACK_HOME", t.TempDir())
	plugin := func(key, repo, path string) lockfile.Package {
		return lockfile.Package{Kind: lockfile.PackagePlugin, Module: key, CacheKey: key, Owner: "owner", Repo: repo, Commit: "pin", Path: path}
	}
	skill := func(key, repo, path string) lockfile.Package {
		pkg := plugin(key, repo, path)
		pkg.Kind = lockfile.PackageSkill
		return pkg
	}
	legacyKey := "1234567890123456-full"
	lock := lockfile.PackLock{
		Config: lockfile.Config{DisabledPlugins: []string{"disabled", legacyKey[:16]}},
		Packages: []lockfile.Package{
			skill("standalone", "repo", "plugin-sibling/free"),
			plugin("z-plugin", "elsewhere", ""),
			skill("nested", "repo", "plugin//nested/"),
			plugin("disabled", "repo", "plugin/"),
			skill("disabled", "other", "exact"),
			skill(legacyKey, "other", "legacy"),
			plugin("a-plugin", "third", "foo"),
			skill("equal", "repo", "plugin/"),
			skill("root-shadow", "elsewhere", "else/child"),
			plugin("", "other", ""),
			skill("survivor", "other", "survivor"),
		},
	}
	const disabled, shadowed, short = native.StagePackageDisabled, native.StagePackageShadowed, native.StagePackageDisabledShort
	want := []byte{0, 0, shadowed, disabled, disabled, short, 0, shadowed, shadowed, 0, 0}
	flags, dispatched := packOverlayFlags(lock)
	switch expectation := os.Getenv("AGENTPACK_TEST_PM_STAGE_OVERLAY"); expectation {
	case "native", "fallback":
		if dispatched != (expectation == "native") {
			t.Fatalf("op 16 dispatch = %t, expected %s", dispatched, expectation)
		}
	}
	if dispatched && !bytes.Equal(flags, want) {
		t.Fatalf("op 16 returned %v, want %v", flags, want)
	}
	for _, key := range []string{"standalone", "nested", "equal", "root-shadow", "survivor", legacyKey, "a-plugin", "z-plugin", "disabled"} {
		root, err := cache.EntryDir(key)
		if err != nil {
			t.Fatal(err)
		}
		body := "---\ndescription: Fixture skill\n---\n" + key + " body.\n"
		switch key {
		case "a-plugin", "z-plugin", "disabled":
			name := "winner"
			if key == "disabled" {
				name = "disabled"
			}
			writeTree(t, root, map[string]string{".claude-plugin/plugin.json": "{}", "skills/" + name + "/SKILL.md": body})
		default:
			writeTree(t, root, map[string]string{"SKILL.md": body})
		}
	}
	stage := func() (PackOverlay, map[string]string) {
		t.Helper()
		plan := PlanPackOverlay(lock)
		if plan.ShadowedCount() != 3 {
			t.Fatalf("overlay shadow count = %d, want 3", plan.ShadowedCount())
		}
		for i, item := range plan {
			if item.Package != lock.Packages[i] || item.Disabled != (want[i]&disabled != 0) ||
				item.DisabledShort != (want[i]&short != 0) || item.Shadowed != (want[i]&shadowed != 0) {
				t.Fatalf("overlay decision %d = %+v, want flags %d", i, item, want[i])
			}
		}
		root := t.TempDir()
		plans, err := StagePackOverlay(lock, []HarnessRoot{{harness.Codex, root}}, mode.ImplicitEffective())
		if err != nil || len(plans) != 4 {
			t.Fatalf("stage overlay: %d package plans, %v", len(plans), err)
		}
		staged := make(map[string]string)
		err = filepath.WalkDir(root, func(path string, entry os.DirEntry, err error) error {
			if err != nil || entry.IsDir() {
				return err
			}
			relative, err := filepath.Rel(root, path)
			if err != nil {
				return err
			}
			data, err := os.ReadFile(path)
			staged[filepath.ToSlash(relative)] = string(data)
			return err
		})
		if err != nil || len(staged) != 3 {
			t.Fatalf("staged files: %v, %v", staged, err)
		}
		for name, body := range map[string]string{"winner": "z-plugin body.", "free": "standalone body.", "survivor": "survivor body."} {
			if got := staged["skills/"+name+"/SKILL.md"]; !strings.Contains(got, body) {
				t.Fatalf("staged %s = %q, want %q", name, got, body)
			}
		}
		return plan, staged
	}
	plan, staged := stage()
	if os.Getenv("AGENTPACK_TEST_PM_REQUIRE_CURRENT") == "1" && os.Getenv("AGENTPACK_TEST_PM_STAGE_OVERLAY") == "native" {
		opaque := lockfile.PackLock{
			Config: lockfile.Config{DisabledPlugins: []string{"opaque\x00key"}},
			Packages: []lockfile.Package{
				{Kind: lockfile.PackagePlugin, CacheKey: "opaque\x00key", Owner: "ow\x00ner", Repo: "repo", Commit: "pin", Path: "tools"},
				{Kind: lockfile.PackageSkill, CacheKey: "skill", Owner: "ow\x00ner", Repo: "repo", Commit: "pin", Path: "tools/example"},
			},
		}
		if flags, ok := packOverlayFlags(opaque); !ok || !reflect.DeepEqual(flags, []byte{disabled, shadowed}) {
			t.Fatalf("opaque overlay: flags %v, dispatched %v", flags, ok)
		}
	}
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	if _, ok := packOverlayFlags(lock); ok {
		t.Fatal("op 16 dispatched with Go forced")
	}
	goPlan, goStaged := stage()
	if !reflect.DeepEqual(staged, goStaged) || !reflect.DeepEqual(plan, goPlan) {
		t.Fatal("overlay decisions or staged bytes differ from forced Go")
	}
}

func BenchmarkPlanPackOverlay(b *testing.B) {
	for _, count := range []int{8, 320} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			var lock lockfile.PackLock
			for i := 0; i < count; i++ {
				pkg := lockfile.Package{Kind: lockfile.PackageSkill, CacheKey: fmt.Sprintf("%064d", i), Owner: "o", Repo: fmt.Sprint(i / 4), Commit: "pin", Path: "plugin/skills/demo"}
				if i%4 == 0 {
					pkg.Kind = lockfile.PackagePlugin
					pkg.Path = "plugin"
				}
				lock.Packages = append(lock.Packages, pkg)
			}
			b.ReportAllocs()
			for b.Loop() {
				if got := PlanPackOverlay(lock).ShadowedCount(); got != count*3/4 {
					b.Fatalf("shadowed count = %d", got)
				}
			}
		})
	}
}

func TestStageSourceTreeRendersOncePerHarnessAndCopiesSupport(t *testing.T) {
	source, claudeRoot, codexRoot := t.TempDir(), t.TempDir(), t.TempDir()
	if err := os.WriteFile(filepath.Join(source, "SKILL.md"), []byte("---\nname: demo\ndescription: Demo\n---\nBody\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(source, "references"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(source, "references", "data.json"), []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	effective := mode.ImplicitEffective()
	roots := []HarnessRoot{{harness.Claude, claudeRoot}, {harness.Codex, codexRoot}}
	plan, err := PlanPackageTree(source, "github.com/o/r/demo", "demo", effective, roots, false)
	if err != nil {
		t.Fatal(err)
	}
	if err := ApplyPackageTreePlan(plan, roots); err != nil {
		t.Fatal(err)
	}
	for _, root := range []string{claudeRoot, codexRoot} {
		for _, relative := range []string{"skills/demo/SKILL.md", "skills/demo/references/data.json"} {
			if _, err := os.Stat(filepath.Join(root, relative)); err != nil {
				t.Fatalf("%s: %v", root, err)
			}
		}
	}
}

func writeTree(t *testing.T, root string, files map[string]string) {
	t.Helper()
	for relative, body := range files {
		path := filepath.Join(root, filepath.FromSlash(relative))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
}

func captureLog(t *testing.T) *bytes.Buffer {
	t.Helper()
	var output bytes.Buffer
	previous := log.Writer()
	log.SetOutput(&output)
	t.Cleanup(func() { log.SetOutput(previous) })
	return &output
}

// alirezarezvani/claude-skills declares "skills": "./.codex/skills/" in
// .codex-plugin/plugin.json, and that directory holds links to the skills.
func TestStageSourceTreeFollowsDeclaredComponentPathsInsideThePackage(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("symbolic links need privileges on Windows")
	}
	source, outside, claudeRoot, codexRoot := t.TempDir(), t.TempDir(), t.TempDir(), t.TempDir()
	writeTree(t, outside, map[string]string{"leak/SKILL.md": "---\nname: leak\ndescription: Outside\n---\nSecret\n"})
	writeTree(t, source, map[string]string{
		".codex-plugin/plugin.json":                `{"name":"skills","skills":"./.codex/skills/"}`,
		".claude-plugin/plugin.json":               `{"name":"skills","commands":["./extra/commands/ship.md"],"agents":"./missing/"}`,
		"engineering/skills/devops/SKILL.md":       "---\nname: devops\ndescription: DevOps\n---\nDeploy things.\n",
		"engineering/skills/devops/scripts/run.py": "print('run')\n",
		"marketing/skills/seo/SKILL.md":            "---\nname: seo\ndescription: SEO\n---\nRank things.\n",
		"extra/commands/ship.md":                   "---\ndescription: Ship it\n---\nShip.\n",
		"skills/local/SKILL.md":                    "---\nname: local\ndescription: Local\n---\nLocal.\n",
	})
	links := map[string]string{
		".codex/skills/devops": "../../engineering/skills/devops",
		".codex/skills/seo":    "../../marketing/skills/seo",
		".codex/skills/local":  "../../skills/local",
		".codex/skills/leak":   filepath.Join(outside, "leak"),
		"skills/linked":        "../marketing/skills/seo",
	}
	for link, target := range links {
		path := filepath.Join(source, filepath.FromSlash(link))
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(target, path); err != nil {
			t.Fatal(err)
		}
	}
	logged := captureLog(t)
	roots := []HarnessRoot{{harness.Claude, claudeRoot}, {harness.Codex, codexRoot}}
	plan, err := PlanPackageTree(source, "github.com/o/skills", "", mode.ImplicitEffective(), roots, true)
	if err != nil {
		t.Fatal(err)
	}
	if err := ApplyPackageTreePlan(plan, roots); err != nil {
		t.Fatal(err)
	}
	for _, root := range []string{claudeRoot, codexRoot} {
		for _, relative := range []string{"skills/devops/SKILL.md", "skills/devops/scripts/run.py", "skills/seo/SKILL.md", "skills/local/SKILL.md", "skills/linked/SKILL.md"} {
			if _, err := os.Stat(filepath.Join(root, relative)); err != nil {
				t.Errorf("%s: %v", root, err)
			}
		}
		if _, err := os.Stat(filepath.Join(root, "skills", "leak")); err == nil {
			t.Fatalf("%s staged a skill from outside the package", root)
		}
	}
	if _, err := os.Stat(filepath.Join(claudeRoot, "commands", "ship.md")); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(codexRoot, "skills", "ship", "SKILL.md")); err != nil {
		t.Fatal(err)
	}
	for _, part := range []string{"skipping skill leak: it links outside the package", `.claude-plugin/plugin.json agents: path "./missing/" does not exist`} {
		if !strings.Contains(logged.String(), part) {
			t.Fatalf("log lacks %q:\n%s", part, logged.String())
		}
	}
}

// The official zoom plugin has commands and skills with the same names.
func TestCodexKeepsACommandWhoseNameIsAlsoASkill(t *testing.T) {
	source, claudeRoot, codexRoot := t.TempDir(), t.TempDir(), t.TempDir()
	writeTree(t, source, map[string]string{
		"skills/build-bot/SKILL.md": "---\nname: build-bot\ndescription: The skill\n---\nSkill body.\n",
		"commands/build-bot.md":     "---\ndescription: The command\n---\nCommand body.\n",
		"agents/build-bot.md":       "---\ndescription: The agent\n---\nAgent body.\n",
		"commands/only-command.md":  "---\ndescription: Alone\n---\nAlone body.\n",
	})
	logged := captureLog(t)
	roots := []HarnessRoot{{harness.Claude, claudeRoot}, {harness.Codex, codexRoot}}
	plan, err := PlanPackageTree(source, "github.com/o/zoom", "", mode.ImplicitEffective(), roots, true)
	if err != nil {
		t.Fatal(err)
	}
	if err := ApplyPackageTreePlan(plan, roots); err != nil {
		t.Fatal(err)
	}
	for relative, body := range map[string]string{
		"skills/build-bot/SKILL.md":         "Skill body.",
		"skills/build-bot-command/SKILL.md": "Command body.",
		"skills/build-bot-agent/SKILL.md":   "Agent body.",
		"skills/only-command/SKILL.md":      "Alone body.",
	} {
		data, err := os.ReadFile(filepath.Join(codexRoot, relative))
		if err != nil || !strings.Contains(string(data), body) {
			t.Fatalf("codex %s = %q, %v", relative, data, err)
		}
	}
	if data, err := os.ReadFile(filepath.Join(codexRoot, "agents", "build-bot.toml")); err != nil || !strings.Contains(string(data), "Agent body.") {
		t.Fatalf("codex custom agent = %q, %v", data, err)
	}
	if data, _ := os.ReadFile(filepath.Join(codexRoot, "skills/build-bot-command/SKILL.md")); !strings.Contains(string(data), "name: build-bot-command") {
		t.Fatalf("converted skill keeps the taken name:\n%s", data)
	}
	if !strings.Contains(logged.String(), "command build-bot is staged as skill build-bot-command") || strings.Contains(logged.String(), "only-command is staged") {
		t.Fatalf("log:\n%s", logged.String())
	}
	// Claude Code has commands and agents, so nothing is renamed there.
	for _, relative := range []string{"commands/build-bot.md", "agents/build-bot.md", "skills/build-bot/SKILL.md"} {
		if _, err := os.Stat(filepath.Join(claudeRoot, relative)); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := os.Stat(filepath.Join(claudeRoot, "skills", "build-bot-command")); err == nil {
		t.Fatal("claude got a renamed skill")
	}
}
