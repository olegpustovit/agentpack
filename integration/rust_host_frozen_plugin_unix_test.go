//go:build linux || darwin

package integration

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	packsync "github.com/olegpustovit/agentpack/internal/sync"
)

func TestRustFrozenPluginGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the candidate PM dylib")
	}
	binary := installFrozenHost(t, host, library)
	goHome, rustHome, project := t.TempDir(), t.TempDir(), t.TempDir()
	t.Setenv("AGENTPACK_IMPL_PM", "go")
	t.Setenv("AGENTPACK_HOME", goHome)
	t.Setenv("AGENTPACK_STAGING_ROOT", t.TempDir())
	t.Setenv("HOME", t.TempDir())
	t.Setenv("CLAUDE_CONFIG_DIR", t.TempDir())
	if err := manifest.WriteStub(project, "fixture", "1.0.0"); err != nil {
		t.Fatal(err)
	}
	write := func(path, contents string, mode os.FileMode) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(contents), mode); err != nil {
			t.Fatal(err)
		}
	}
	frontmatter := "---\nname: Fixture\ndescription: Tests the plugin path\n---\nBody"
	sources := map[string]string{}
	seed := func(t *testing.T, source, name string, kind lockfile.PackageKind, missing bool) lockfile.Package {
		t.Helper()
		t.Setenv("AGENTPACK_HOME", goHome)
		key, commit, _, digest, err := cache.CopyPackageDirToCache(source, "plugin-fixture:"+name)
		if err != nil {
			t.Fatal(err)
		}
		sources[key] = source
		entry := lockfile.Package{
			Module: "local/" + name, Kind: kind, Owner: "path", Repo: name,
			URL: cache.FileURL(source), CacheKey: key, Commit: commit, ContentHash: digest,
		}
		if missing {
			if err := os.RemoveAll(filepath.Join(goHome, "cache", key)); err != nil {
				t.Fatal(err)
			}
		} else {
			t.Setenv("AGENTPACK_HOME", rustHome)
			if ready, err := cache.EnsureLockCached(entry, nil); !ready || err != nil {
				t.Fatalf("seed native cache: %t %v", ready, err)
			}
		}
		t.Setenv("AGENTPACK_HOME", goHome)
		return entry
	}
	lock := lockfile.EmptyForProject(project)
	var restoreSource string
	for _, name := range []string{"warm", "restore", "disabled"} {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), fmt.Sprintf(`{"name":%q,"version":"1.0.0"}`, name), 0600)
		write(filepath.Join(source, "skills", name, "SKILL.md"), frontmatter, 0755)
		write(filepath.Join(source, "skills", name, "refs", "SKILL.md"), "verbatim nested documentation", 0600)
		write(filepath.Join(source, "commands", name, "review.MDC"), frontmatter, 0755)
		write(filepath.Join(source, "commands", name+"-check.md"), "---\ndescription: Check the package\n---\n", 0600)
		write(filepath.Join(source, "commands", name, "README.md"), "verbatim command documentation", 0755)
		write(filepath.Join(source, "commands", name, "assets", "template.txt"), "verbatim command support", 0600)
		agentFile := "review-" + name + ".md"
		write(filepath.Join(source, "agents", name+"-a", agentFile), frontmatter+" first nested", 0755)
		write(filepath.Join(source, "agents", name+"-z", agentFile), frontmatter+" second nested", 0755)
		write(filepath.Join(source, "agents", agentFile), frontmatter+" top level", 0755)
		write(filepath.Join(source, "agents", name+"-a", "README.md"), "verbatim agent documentation", 0600)
		write(filepath.Join(source, "agents", name+"-check.md"), "---\ndescription: Check the package\n---\n", 0600)
		rule := "---\nname: Fixture rule\ndescription: Apply the package rule\nalwaysApply: true\nglobs: src/**/*.rs\ndisable-model-invocation: true\n---\nRule body"
		write(filepath.Join(source, "rules", name+"-a", name+".mdc"), rule, 0755)
		write(filepath.Join(source, "rules", name+"-z", name+".mdc"), rule+" later", 0600)
		write(filepath.Join(source, "rules", name+"-check.md"), "---\ndescription: Check the rule\n---\n", 0600)
		write(filepath.Join(source, "utils", name), "#!/bin/sh\nexit 0\n", 0755)
		entry := seed(t, source, name, lockfile.PackagePlugin, name == "restore")
		if name == "restore" {
			restoreSource = source
		}
		lock.Packages = append(lock.Packages, entry)
		if name == "disabled" {
			lock.Config.DisabledPlugins = []string{entry.CacheKey[:16]}
		}
	}
	warm, restore := lock.Packages[0], lock.Packages[1]
	bareSource := t.TempDir()
	write(filepath.Join(bareSource, "SKILL.md"), frontmatter+" from a shadowed package", 0600)
	shadowed := seed(t, bareSource, "shadowed", lockfile.PackageSkill, false)
	shadowed.Repo, shadowed.Path, shadowed.Commit = warm.Repo, "skills/warm", warm.Commit
	lock.Packages = append(lock.Packages, shadowed)
	rawLock, err := lock.SaveBytes(project)
	if err != nil {
		t.Fatal(err)
	}
	claude := harness.Claude
	if err := packsync.NewService().RestoreFrozenOptions(t.Context(), project, packsync.SyncOptions{Target: &claude, StrictExternal: true}); err != nil {
		t.Fatal(err)
	}
	goBundle, err := paths.StagingBundleDir(project, mode.DefaultName, "plugins")
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("AGENTPACK_HOME", rustHome)
	command := func(destination string) *exec.Cmd {
		return exec.CommandContext(t.Context(), binary, "pm", "frozen-sync", project, destination)
	}
	destination := filepath.Join(t.TempDir(), "published")
	out, err := command(destination).Output()
	if failure, ok := err.(*exec.ExitError); ok {
		t.Fatalf("native plugin sync: %v: %s", err, failure.Stderr)
	}
	if err != nil {
		t.Fatal(err)
	}
	var receipt struct {
		StageDigest                                string
		StagedSkills, StagedPlugins, LocalRestores int
	}
	if err := json.Unmarshal(out, &receipt); err != nil || receipt.StagedSkills != 8 || receipt.StagedPlugins != 2 || receipt.LocalRestores != 1 {
		t.Fatalf("native plugin receipt = %+v (%v): %s", receipt, err, out)
	}
	treeDigest := func(root string) string {
		t.Helper()
		digest, err := cache.TreeDigest(root)
		if err != nil {
			t.Fatal(err)
		}
		return digest
	}
	for _, directory := range []string{"skills", "utils", "commands", "agents", "rules"} {
		if got, want := treeDigest(filepath.Join(destination, directory)), treeDigest(filepath.Join(goBundle, directory)); got != want {
			t.Fatalf("%s digest = %s, Go = %s", directory, got, want)
		}
	}
	for _, name := range []string{"warm", "restore"} {
		agent := "review-" + name + ".md"
		for _, relative := range []string{
			filepath.Join("utils", name), filepath.Join("skills", name, "SKILL.md"),
			filepath.Join("commands", name, "review.MDC"), filepath.Join("commands", name, "README.md"),
			filepath.Join("agents", agent), filepath.Join("agents", name+"-a", agent), filepath.Join("agents", name+"-z", agent),
			filepath.Join("rules", name+"-a", name+".mdc"), filepath.Join("skills", name+"-rule", "SKILL.md"), filepath.Join("skills", name+"-rule-2", "SKILL.md"),
		} {
			got, err := os.Stat(filepath.Join(destination, relative))
			want, goErr := os.Stat(filepath.Join(goBundle, relative))
			if err != nil || goErr != nil || got.Mode().Perm() != want.Mode().Perm() {
				t.Fatalf("%s mode differs: native %v (%v), Go %v (%v)", relative, got, err, want, goErr)
			}
		}
	}
	if treeDigest(destination) != receipt.StageDigest || treeDigest(filepath.Join(rustHome, "cache", warm.CacheKey)) != warm.ContentHash {
		t.Fatal("overlay receipt or verified warm cache changed")
	}
	for _, absent := range []string{
		filepath.Join(rustHome, "cache", restore.CacheKey),
		filepath.Join(restoreSource, ".cursor-plugin"),
		filepath.Join(destination, ".claude-plugin"),
		filepath.Join(destination, "skills", "disabled"),
		filepath.Join(destination, "commands", "disabled"),
		filepath.Join(destination, "agents", "review-disabled.md"),
	} {
		if _, err := os.Lstat(absent); !os.IsNotExist(err) {
			t.Fatalf("unexpected materialization of %s: %v", absent, err)
		}
	}

	var replayBase []stagingReplayFile
	if goParityFixtureDir(t) != "" {
		replayBase = recordFrozenInputs(t, project, rustHome, sources, nil)
		var overlay []stagingReplayFile
		digests := map[string]string{}
		for _, directory := range []string{"skills", "utils", "commands", "agents", "rules"} {
			overlay = append(overlay, captureStagingReplayTree(t, filepath.Join(goBundle, directory), directory, strings.NewReplacer())...)
			digests[directory] = treeDigest(filepath.Join(goBundle, directory))
		}
		recordGoParity(t, "overlay.json", overlay)
		recordGoParity(t, "details.json", []any{map[string]any{"digests": digests, "warm": warm.CacheKey,
			"content_hash": warm.ContentHash, "restore": restore.CacheKey}})
	}
	assertFailure := func(t *testing.T, status int, diagnostic string) {
		t.Helper()
		if goParityFixtureDir(t) != "" {
			recordFrozenInputs(t, project, rustHome, sources, replayBase)
			recordGoParity(t, "refusal.json", []any{map[string]any{"status": status, "diagnostic": diagnostic}})
		}
		parent := t.TempDir()
		out, err := command(filepath.Join(parent, "published")).CombinedOutput()
		if failure, ok := err.(*exec.ExitError); !ok || failure.ExitCode() != status || !bytes.Contains(out, []byte(diagnostic)) {
			t.Fatalf("expected exit %d and %q, got %v: %s", status, diagnostic, err, out)
		}
		if entries, err := os.ReadDir(parent); err != nil || len(entries) != 0 {
			t.Fatalf("failed plugin sync left output or scratch: %v %v", entries, err)
		}
	}
	assertProjection := func(t *testing.T, directories ...string) string {
		t.Helper()
		t.Setenv("AGENTPACK_HOME", goHome)
		if err := packsync.NewService().RestoreFrozenOptions(t.Context(), project, packsync.SyncOptions{Target: &claude, StrictExternal: true}); err != nil {
			t.Fatal(err)
		}
		bundle, err := paths.StagingBundleDir(project, mode.DefaultName, "plugins")
		if err != nil {
			t.Fatal(err)
		}
		t.Setenv("AGENTPACK_HOME", rustHome)
		published := filepath.Join(t.TempDir(), "published")
		if out, err := command(published).CombinedOutput(); err != nil {
			t.Fatalf("stage projection: %v: %s", err, out)
		}
		digests := map[string]string{}
		for _, dir := range directories {
			want := treeDigest(filepath.Join(bundle, dir))
			if got := treeDigest(filepath.Join(published, dir)); got != want {
				t.Fatalf("%s digest = %s, Go = %s", dir, got, want)
			}
			digests[dir] = want
		}
		if goParityFixtureDir(t) != "" {
			recordFrozenInputs(t, project, rustHome, sources, replayBase)
			recordGoParity(t, "digests.json", []map[string]string{digests})
		}
		return published
	}
	t.Run("changed local plugin", func(t *testing.T) {
		path := filepath.Join(restoreSource, "skills", "restore", "SKILL.md")
		write(path, frontmatter+" tampered", 0755)
		t.Cleanup(func() { write(path, frontmatter, 0755) })
		assertFailure(t, 1, restore.ContentHash)
	})
	t.Run("tampered disabled plugin", func(t *testing.T) {
		disabled := lock.Packages[2]
		path := filepath.Join(rustHome, "cache", disabled.CacheKey, "skills", "disabled", "SKILL.md")
		write(path, frontmatter+" tampered", 0755)
		t.Cleanup(func() { write(path, frontmatter, 0755) })
		assertFailure(t, 1, disabled.ContentHash)
	})
	t.Run("declared components", func(t *testing.T) {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"declared","skills":"alternate/n*","commands":"tasks/*.md","agents":"team","rules":"policy/*.mdc"}`, 0600)
		write(filepath.Join(source, "alternate", "new", "SKILL.md"), frontmatter, 0600)
		write(filepath.Join(source, "alternate", "new", "script.sh"), "#!/bin/sh\nexit 0\n", 0755)
		write(filepath.Join(source, "tasks", "inspect.md"), frontmatter, 0600)
		write(filepath.Join(source, "team", "review.md"), frontmatter, 0600)
		write(filepath.Join(source, "policy", "scope.mdc"), frontmatter, 0600)
		write(filepath.Join(source, ".claude", "skills", "native", "SKILL.md"), frontmatter+" from a native prefix", 0600)
		write(filepath.Join(source, ".claude", "skills", "native", "helper.sh"), "#!/bin/sh\nexit 0\n", 0755)
		write(filepath.Join(source, ".cursor", "commands", "native.md"), frontmatter, 0600)
		write(filepath.Join(source, ".opencode", "agents", "native.md"), frontmatter, 0600)
		write(filepath.Join(source, "commands", "native.md"), frontmatter+" top-level command wins", 0600)
		entry := seed(t, source, "declared", lockfile.PackagePlugin, false)
		t.Setenv("AGENTPACK_HOME", rustHome)
		declared := lock
		declared.Packages = []lockfile.Package{entry}
		if err := declared.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		published := assertProjection(t, "skills", "commands", "agents")
		if _, err := os.Lstat(filepath.Join(published, "rules")); !os.IsNotExist(err) {
			t.Fatalf("declared rules contributed unexpected verbatim files: %v", err)
		}
	})
	t.Run("linked package artifacts", func(t *testing.T) {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"linked"}`, 0600)
		write(filepath.Join(source, "definitions", "guide.md"), frontmatter, 0600)
		write(filepath.Join(source, "assets", "tool.sh"), "#!/bin/sh\nexit 0\n", 0755)
		entry := seed(t, source, "linked", lockfile.PackagePlugin, false)
		goCache := filepath.Join(goHome, "cache", entry.CacheKey)
		rustCache := filepath.Join(rustHome, "cache", entry.CacheKey)
		// Archive packages preserve links that path dependencies leave out.
		for _, tree := range []string{goCache, rustCache} {
			root := filepath.Join(tree, "skills", "linked")
			if err := os.MkdirAll(root, 0700); err != nil {
				t.Fatal(err)
			}
			for name, target := range map[string]string{"SKILL.md": "../../definitions/guide.md", "tools": "../../assets"} {
				if err := os.Symlink(target, filepath.Join(root, name)); err != nil {
					t.Fatal(err)
				}
			}
		}
		entry.ContentHash = treeDigest(goCache)
		t.Setenv("AGENTPACK_HOME", rustHome)
		linked := lock
		linked.Packages = []lockfile.Package{entry}
		if err := linked.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		published := assertProjection(t, "skills")
		file := filepath.Join(published, "skills", "linked", "tools", "tool.sh")
		if info, err := os.Lstat(file); err != nil || !info.Mode().IsRegular() || info.Mode()&0111 == 0 {
			t.Fatalf("linked support file permissions = %v, %v", info, err)
		}
	})
	t.Run("rich command", func(t *testing.T) {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"rich"}`, 0600)
		frontmatter := "---\nname: Review\ndescription: Tests the command path\nallowed-tools: [Read, Grep]\nargument-hint: '[revision]'\narguments:\n  revision: HEAD\n---\nBody"
		write(filepath.Join(source, "commands", "review.md"), frontmatter, 0600)
		entry := seed(t, source, "rich", lockfile.PackagePlugin, false)
		t.Setenv("AGENTPACK_HOME", rustHome)
		rich := lock
		rich.Packages = []lockfile.Package{entry}
		if err := rich.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		assertProjection(t, "commands")
	})
	t.Run("rich agent", func(t *testing.T) {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"rich-agent"}`, 0600)
		write(filepath.Join(source, "agents", "team", "review.md"), "---\nname: Review\ndescription: Tests the agent path\ntools: Read\n---\nBody", 0600)
		entry := seed(t, source, "rich-agent", lockfile.PackagePlugin, false)
		t.Setenv("AGENTPACK_HOME", rustHome)
		rich := lock
		rich.Packages = []lockfile.Package{entry}
		if err := rich.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		assertProjection(t, "agents")
	})
	t.Run("rule glob array", func(t *testing.T) {
		source := t.TempDir()
		write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"rich-rule"}`, 0600)
		write(filepath.Join(source, "rules", "review.mdc"), "---\ndescription: Check the package\nglobs: [a, b]\n---\nBody", 0600)
		entry := seed(t, source, "rich-rule", lockfile.PackagePlugin, false)
		t.Setenv("AGENTPACK_HOME", rustHome)
		rich := lock
		rich.Packages = []lockfile.Package{entry}
		if err := rich.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		assertProjection(t, "skills", "rules")
	})
	t.Run("ownership conflict", func(t *testing.T) {
		conflict := lock
		conflict.Packages = append([]lockfile.Package(nil), lock.Packages...)
		conflict.Packages[len(conflict.Packages)-1].Commit = "other"
		if err := conflict.Save(project); err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
		assertFailure(t, 2, "multiple packages own output")
	})
	for _, conflict := range []struct{ name, path string }{
		{"command subtree ownership conflict", "commands/warm/other.md"},
		{"flattened agent ownership conflict", "agents/other-team/review-warm.md"},
		{"converted rule ownership conflict", "rules/other-team/warm-rule.md"},
	} {
		t.Run(conflict.name, func(t *testing.T) {
			source := t.TempDir()
			write(filepath.Join(source, ".claude-plugin", "plugin.json"), `{"name":"overlap"}`, 0600)
			write(filepath.Join(source, filepath.FromSlash(conflict.path)), frontmatter, 0600)
			entry := seed(t, source, "overlap", lockfile.PackagePlugin, false)
			t.Setenv("AGENTPACK_HOME", rustHome)
			overlap := lock
			overlap.Packages = []lockfile.Package{warm, entry}
			if err := overlap.Save(project); err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { write(paths.LockPath(project), string(rawLock), 0644) })
			assertFailure(t, 2, "multiple packages own output")
		})
	}

	t.Run("competing publishers", func(t *testing.T) {
		parent := t.TempDir()
		path := filepath.Join(parent, "published")
		first, second := command(path), command(path)
		if err := first.Start(); err != nil {
			t.Fatal(err)
		}
		startSecond := second.Start()
		firstErr := first.Wait()
		if startSecond != nil {
			t.Fatal(startSecond)
		}
		secondErr := second.Wait()
		if firstErr == nil {
			firstErr, secondErr = secondErr, firstErr
		}
		if failure, ok := firstErr.(*exec.ExitError); !ok || failure.ExitCode() != 1 || secondErr != nil {
			t.Fatalf("competing publishers: %v, %v", firstErr, secondErr)
		}
		entries, err := os.ReadDir(parent)
		if err != nil || len(entries) != 1 || treeDigest(path) != receipt.StageDigest {
			t.Fatalf("unexpected concurrent publication: %v %v", entries, err)
		}
	})
	if got, err := os.ReadFile(paths.LockPath(project)); err != nil || !bytes.Equal(got, rawLock) {
		t.Fatalf("plugin staging changed the frozen lock: %v", err)
	}
}
