package staging

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/hooks"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
)

const codexAuthoredHooks = "codex/hooks.json"

type HookSeed struct {
	Target   harness.Target
	Path     string
	Authored bool
}

func CollectHooks(projectRoot string, lock lockfile.PackLock, seeds []HookSeed, effective mode.Effective) (hooks.Bundle, error) {
	var bundle hooks.Bundle
	for _, seed := range seeds {
		if !paths.IsRegularFile(seed.Path) {
			continue
		}
		source := "user"
		if seed.Authored {
			source = "workspace"
		}
		parsed, err := parseSource(hooks.SeededNative, "seeded-"+string(seed.Target)+"-"+source, "", filepath.Dir(seed.Path), seed.Path, filepath.Base(seed.Path))
		if err != nil {
			return hooks.Bundle{}, err
		}
		for i := range parsed.Hooks {
			parsed.Hooks[i].Origin.SeedTarget = seed.Target
		}
		bundle.Hooks = append(bundle.Hooks, parsed.Hooks...)
		bundle.Skipped = append(bundle.Skipped, parsed.Skipped...)
	}
	plugins := packagesByKind(lock, lockfile.PackagePlugin)
	if err := collectPackages(plugins, hooks.PackPlugin, effective, &bundle); err != nil {
		return hooks.Bundle{}, err
	}
	skills := packagesByKind(lock, lockfile.PackageSkill)
	for _, skill := range skills {
		if skillShadowed(skill, plugins) {
			continue
		}
		if err := collectPackages([]lockfile.Package{skill}, hooks.BareSkill, effective, &bundle); err != nil {
			return hooks.Bundle{}, err
		}
	}
	dotAgents := paths.ProjectDotAgentsDir(projectRoot)
	dotHooks := filepath.Join(dotAgents, "hooks", "hooks.json")
	if paths.IsRegularFile(dotHooks) {
		allowed, err := effective.AllowsDotAgentsPath("hooks/hooks.json")
		if err != nil {
			return hooks.Bundle{}, err
		}
		if allowed {
			parsed, err := parseSource(hooks.DotAgents, "dot-agents", "", dotAgents, dotHooks, "hooks/hooks.json")
			if err != nil {
				return hooks.Bundle{}, err
			}
			bundle.Hooks = append(bundle.Hooks, parsed.Hooks...)
			bundle.Skipped = append(bundle.Skipped, parsed.Skipped...)
		}
	}
	sort.SliceStable(bundle.Hooks, func(i, j int) bool {
		a, b := bundle.Hooks[i].Origin, bundle.Hooks[j].Origin
		if a.Layer.Rank() != b.Layer.Rank() {
			return a.Layer.Rank() < b.Layer.Rank()
		}
		if a.Module != b.Module {
			return a.Module < b.Module
		}
		if a.SourceRelative != b.SourceRelative {
			return a.SourceRelative < b.SourceRelative
		}
		if a.EventIndex != b.EventIndex {
			return a.EventIndex < b.EventIndex
		}
		if a.MatcherGroupIndex != b.MatcherGroupIndex {
			return a.MatcherGroupIndex < b.MatcherGroupIndex
		}
		return a.HookIndex < b.HookIndex
	})
	return bundle, nil
}

func collectPackages(packages []lockfile.Package, layer hooks.Layer, effective mode.Effective, bundle *hooks.Bundle) error {
	for _, pkg := range packages {
		if pkg.CacheKey == "" {
			continue
		}
		root, err := cache.EntryDir(pkg.CacheKey)
		if err != nil {
			return err
		}
		eventOffset := 0
		for _, source := range packageSources(root, pkg, layer, bundle) {
			allowed, err := effective.AllowsPackagePath(pkg.Module, source.gate)
			if err != nil {
				return err
			}
			if !allowed {
				continue
			}
			origin := hooks.Origin{Layer: layer, Module: pkg.Module, CacheKey: pkg.CacheKey, SourceRelative: source.relative, SourceRoot: root, SourceFile: source.file, SourceDigest: source.digest, PackageKey: packageKey(pkg.CacheKey, pkg.Module, layer)}
			var parsed hooks.Bundle
			if source.dialect == hooks.CursorDialect {
				parsed, err = hooks.ParseCursor(source.file, source.value, origin)
			} else {
				parsed, err = hooks.ParseNested(source.file, source.value, origin)
			}
			if err != nil {
				// One unreadable hook file does not take the package down.
				bundle.Skip(origin, source.file, "skipping this hook file: %v", err)
				continue
			}
			highest := eventOffset
			for index := range parsed.Hooks {
				hook := &parsed.Hooks[index]
				if hook.Dialect == "" {
					hook.Dialect = source.dialect
				}
				// Spec files are named by event index within a package, so
				// each further hook file of the package continues the count.
				hook.Origin.EventIndex += eventOffset
				highest = max(highest, hook.Origin.EventIndex+1)
			}
			eventOffset = highest
			bundle.Hooks = append(bundle.Hooks, parsed.Hooks...)
			bundle.Skipped = append(bundle.Skipped, parsed.Skipped...)
		}
	}
	return nil
}

// hookSource is one place a package defines hooks: a file, or an object
// written inline in a plugin manifest.
type hookSource struct {
	dialect  hooks.Dialect
	relative string
	gate     string
	file     string
	value    any
	digest   string
}

// packageSources lists a package's hook definitions as the plugin formats
// give them: hooks/hooks.json, read as Cursor's format when its events are
// Cursor's and as Claude Code's otherwise, then what each plugin.json declares
// under hooks, as a path, inline, or an array of them. A file two manifests
// share is read once, for the first of them.
func packageSources(root string, pkg lockfile.Package, layer hooks.Layer, bundle *hooks.Bundle) []hookSource {
	var sources []hookSource
	read := make(map[string]bool)
	origin := hooks.Origin{Layer: layer, Module: pkg.Module}
	file := func(path, relative string, dialect hooks.Dialect) {
		resolved, err := filepath.EvalSymlinks(path)
		if err != nil || read[resolved] || !paths.IsRegularFile(resolved) {
			return
		}
		read[resolved] = true
		data, err := os.ReadFile(resolved)
		var value any
		if err == nil {
			err = json.Unmarshal(data, &value)
		}
		if err != nil {
			bundle.Skip(origin, resolved, "skipping this hook file: %v", err)
			return
		}
		if dialect == "" {
			dialect = hooks.ClaudeDialect
			if hooks.LooksLikeCursor(value) {
				dialect = hooks.CursorDialect
			}
		}
		digest := sha256.Sum256(data)
		sources = append(sources, hookSource{dialect: dialect, relative: relative, gate: relative, file: resolved, value: value, digest: hex.EncodeToString(digest[:])})
	}
	file(filepath.Join(root, "hooks", "hooks.json"), "hooks/hooks.json", "")
	dialects := map[string]hooks.Dialect{"omp": hooks.ClaudeDialect, "claude": hooks.ClaudeDialect, "cursor": hooks.CursorDialect, "codex": hooks.CodexDialect}
	for _, manifest := range cache.ReadPluginManifests(root) {
		dialect := dialects[manifest.Vendor]
		paths, inline := manifest.Declared("hooks")
		if manifest.Vendor == "codex" && len(paths) == 0 && len(inline) == 0 {
			// Codex also reads a plugin's hooks from hooks.json at the plugin root
			// when the manifest declares none (openai/plugins: figma).
			file(filepath.Join(root, "hooks.json"), "hooks.json", dialect)
		}
		for _, declared := range paths {
			resolved, err := cache.ResolveInside(root, declared)
			if err != nil {
				bundle.Skip(origin, manifest.Relative, "skipping its hooks: %v", err)
				continue
			}
			file(resolved, strings.TrimPrefix(filepath.ToSlash(declared), "./"), dialect)
		}
		for index, raw := range inline {
			var events any
			if err := json.Unmarshal(raw, &events); err != nil {
				continue
			}
			// An inline value is the event map itself, without the wrapper a file has.
			if object, ok := events.(map[string]any); ok {
				if _, wrapped := object["hooks"].(map[string]any); !wrapped {
					events = map[string]any{"hooks": object}
				}
			}
			manifestPath := filepath.Join(root, filepath.FromSlash(manifest.Relative))
			data, err := os.ReadFile(manifestPath)
			if err != nil {
				bundle.Skip(origin, manifestPath, "skipping its hooks: %v", err)
				continue
			}
			digest := sha256.Sum256(data)
			sources = append(sources, hookSource{dialect: dialect, relative: fmt.Sprintf("%s#hooks[%d]", manifest.Relative, index), gate: manifest.Relative, file: manifestPath, value: events, digest: hex.EncodeToString(digest[:])})
		}
	}
	return sources
}

func parseSource(layer hooks.Layer, module, cacheKey, sourceRoot, sourceFile, sourceRelative string) (hooks.Bundle, error) {
	data, err := os.ReadFile(sourceFile)
	if err != nil {
		return hooks.Bundle{}, err
	}
	var value any
	if err := json.Unmarshal(data, &value); err != nil {
		return hooks.Bundle{}, fmt.Errorf("parse %s: %w", sourceFile, err)
	}
	digest := sha256.Sum256(data)
	origin := hooks.Origin{Layer: layer, Module: module, CacheKey: cacheKey, SourceRelative: sourceRelative, SourceRoot: sourceRoot, SourceFile: sourceFile, SourceDigest: hex.EncodeToString(digest[:]), PackageKey: packageKey(cacheKey, module, layer)}
	if layer == hooks.SeededNative {
		return hooks.ParseCodex(sourceFile, value, origin)
	}
	return hooks.ParseNested(sourceFile, value, origin)
}

func packageKey(cacheKey, module string, layer hooks.Layer) string {
	if cacheKey != "" {
		return cacheKey
	}
	prefix := map[hooks.Layer]string{hooks.SeededNative: "seeded", hooks.PackPlugin: "plugin", hooks.BareSkill: "skill", hooks.DotAgents: "dot-agents"}[layer]
	return prefix + "-" + paths.Dashed(module)
}

func packagesByKind(lock lockfile.PackLock, kind lockfile.PackageKind) []lockfile.Package {
	var result []lockfile.Package
	for _, pkg := range lock.Packages {
		if pkg.Kind == kind {
			result = append(result, pkg)
		}
	}
	sort.Slice(result, func(i, j int) bool { return result[i].Module < result[j].Module })
	return result
}

func skillShadowed(skill lockfile.Package, plugins []lockfile.Package) bool {
	for _, plugin := range plugins {
		if plugin.CacheKey == "" || plugin.Commit == "" || plugin.Owner == "" || plugin.Repo == "" || skill.Owner != plugin.Owner || skill.Repo != plugin.Repo || skill.Commit != plugin.Commit {
			continue
		}
		prefix, path := strings.TrimSuffix(plugin.Path, "/"), strings.TrimSuffix(skill.Path, "/")
		if prefix == "" || path == prefix || strings.HasPrefix(path, prefix+"/") {
			return true
		}
	}
	return false
}
