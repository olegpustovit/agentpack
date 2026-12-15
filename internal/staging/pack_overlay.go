package staging

import (
	"fmt"
	"log"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"

	"github.com/olegpustovit/agentpack/internal/artifacts"
	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/native"
)

type HarnessRoot struct {
	Target harness.Target
	Path   string
}

// OverlayPackage records how the lock's package affects the staged overlay.
type OverlayPackage struct {
	lockfile.Package
	Disabled, DisabledShort, Shadowed bool
}

type PackOverlay []OverlayPackage

// PlanPackOverlay computes package eligibility in lock order, before checking the cache.
func PlanPackOverlay(lock lockfile.PackLock) PackOverlay {
	if len(lock.Packages) == 0 {
		return nil
	}
	flags, nativeOK := packOverlayFlags(lock)
	var plugins []lockfile.Package
	if !nativeOK {
		plugins = lock.Plugins()
	}
	plan := make(PackOverlay, len(lock.Packages))
	for i, pkg := range lock.Packages {
		item := OverlayPackage{Package: pkg}
		if nativeOK {
			item.Disabled = flags[i]&native.StagePackageDisabled != 0
			item.DisabledShort = flags[i]&native.StagePackageDisabledShort != 0
			item.Shadowed = flags[i]&native.StagePackageShadowed != 0
		} else {
			item.Disabled = slices.Contains(lock.Config.DisabledPlugins, pkg.CacheKey)
			item.DisabledShort = !item.Disabled && disabledPlugin(lock, pkg.CacheKey)
			item.Shadowed = pkg.Kind == lockfile.PackageSkill && skillIsShadowed(pkg, plugins)
		}
		plan[i] = item
	}
	return plan
}

func packOverlayFlags(lock lockfile.PackLock) ([]byte, bool) {
	return native.StageOverlay(len(lock.Packages), func(yield func(native.StagePackage) bool) {
		for _, pkg := range lock.Packages {
			kind := byte('o')
			switch pkg.Kind {
			case lockfile.PackagePlugin:
				kind = 'p'
			case lockfile.PackageSkill:
				kind = 's'
			}
			if !yield(native.StagePackage{Kind: kind, Key: pkg.CacheKey, Owner: pkg.Owner, Repo: pkg.Repo, Commit: pkg.Commit, Path: pkg.Path}) {
				return
			}
		}
	}, lock.Config.DisabledPlugins)
}

// Ordered returns the packages of one kind in staging precedence order.
func (plan PackOverlay) Ordered(kind lockfile.PackageKind) []OverlayPackage {
	var packages []OverlayPackage
	for _, item := range plan {
		if item.Kind == kind {
			packages = append(packages, item)
		}
	}
	sort.Slice(packages, func(i, j int) bool { return packages[i].CacheKey < packages[j].CacheKey })
	return packages
}

func (plan PackOverlay) ShadowedCount() int {
	count := 0
	for _, item := range plan {
		if item.Shadowed {
			count++
		}
	}
	return count
}

func StagePackOverlay(lock lockfile.PackLock, roots []HarnessRoot, effective mode.Effective) ([]PackageTreePlan, error) {
	var plans []PackageTreePlan
	overlay := PlanPackOverlay(lock)
	for _, plugin := range overlay.Ordered(lockfile.PackagePlugin) {
		if plugin.CacheKey == "" || plugin.Disabled || plugin.DisabledShort {
			continue
		}
		cacheRoot, err := cache.EntryDir(plugin.CacheKey)
		if err != nil {
			continue
		}
		if !cache.HasPluginManifest(cacheRoot) {
			log.Printf("warning: skip plugin staging: cache missing manifest at %s", cacheRoot)
			continue
		}
		plan, err := PlanPackageTree(cacheRoot, plugin.Module, "", effective, roots, true)
		if err != nil {
			return nil, err
		}
		plans = append(plans, plan)
		if err := ApplyPackageTreePlan(plan, roots); err != nil {
			return nil, err
		}
	}
	for _, skill := range overlay.Ordered(lockfile.PackageSkill) {
		if skill.CacheKey == "" || skill.Disabled || skill.DisabledShort || skill.Shadowed {
			continue
		}
		cacheRoot, err := cache.EntryDir(skill.CacheKey)
		if err != nil {
			continue
		}
		if info, err := os.Stat(filepath.Join(cacheRoot, "SKILL.md")); err != nil || !info.Mode().IsRegular() {
			log.Printf("warning: skip skill staging: SKILL.md missing at %s", cacheRoot)
			continue
		}
		plan, err := PlanPackageTree(cacheRoot, skill.Module, SkillFolderName(skill.Package), effective, roots, false)
		if err != nil {
			return nil, err
		}
		plans = append(plans, plan)
		if err := ApplyPackageTreePlan(plan, roots); err != nil {
			return nil, err
		}
	}
	return plans, nil
}

// convertedNames names the skills that a package's commands, agents and rules
// become on a target without those kinds. An item keeps its own name when it
// is free; otherwise it gets the name followed by its kind (review-command),
// then by a number. Items must be offered in staging order.
type convertedNames struct {
	skills map[string]string
	taken  map[harness.Target]map[string]bool
}

// newConvertedNames takes the package's own skills, by storage name.
func newConvertedNames(skills map[string]string) *convertedNames {
	return &convertedNames{skills: skills, taken: make(map[harness.Target]map[string]bool)}
}

// forTarget returns the artifact as it is staged for target.
func (names *convertedNames) forTarget(artifact *artifacts.Markdown, target harness.Target, layout *artifacts.Layout) artifacts.Markdown {
	if artifact.Kind == artifacts.Skill || layout.Kind(artifact.Kind) != artifacts.Skill {
		return *artifact
	}
	if names.taken[target] == nil {
		names.taken[target] = make(map[string]bool)
	}
	free := func(name string) bool {
		_, skill := names.skills[name]
		return !skill && !names.taken[target][name]
	}
	name := artifact.StorageName
	if !free(name) {
		name = artifact.StorageName + "-" + artifact.Kind.Word()
		for suffix := 2; !free(name); suffix++ {
			name = fmt.Sprintf("%s-%s-%d", artifact.StorageName, artifact.Kind.Word(), suffix)
		}
	}
	names.taken[target][name] = true
	if name == artifact.StorageName {
		return *artifact
	}
	return artifact.Renamed(name)
}

func SkillFolderName(pkg lockfile.Package) string {
	if pkg.Path == "" {
		return pkg.Repo
	}
	name := filepath.Base(filepath.FromSlash(strings.TrimRight(pkg.Path, "/")))
	if name == "." || name == string(filepath.Separator) {
		return pkg.Repo
	}
	return name
}

func skillIsShadowed(skill lockfile.Package, plugins []lockfile.Package) bool {
	for _, plugin := range plugins {
		if plugin.Kind != lockfile.PackagePlugin || plugin.CacheKey == "" || plugin.Commit == "" || plugin.Owner == "" || plugin.Repo == "" {
			continue
		}
		if skill.Owner != plugin.Owner || skill.Repo != plugin.Repo || skill.Commit != plugin.Commit {
			continue
		}
		pluginPath, skillPath := strings.TrimRight(plugin.Path, "/"), strings.TrimRight(skill.Path, "/")
		if pluginPath == "" || skillPath == pluginPath || strings.HasPrefix(skillPath, pluginPath+"/") {
			return true
		}
	}
	return false
}

// copyStagedFile replaces the destination so it never overwrites a shared hard link.
func copyStagedFile(source, destination string) error {
	info, err := os.Stat(source)
	if err != nil {
		return fmt.Errorf("inspect %s: %w", source, err)
	}
	data, err := os.ReadFile(source)
	if err != nil {
		return fmt.Errorf("read %s: %w", source, err)
	}
	if err := writeFile(destination, data); err != nil {
		return err
	}
	if err := os.Chmod(destination, 0o644|info.Mode().Perm()&0o111); err != nil {
		return fmt.Errorf("set staged permissions %s: %w", destination, err)
	}
	return nil
}

func writeFile(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return fmt.Errorf("create parent for %s: %w", path, err)
	}
	// Staged verbatim files may be hard links shared between harness roots;
	// replace the path rather than write through it.
	_ = os.Remove(path)
	if err := os.WriteFile(path, data, 0o644); err != nil {
		return fmt.Errorf("write %s: %w", path, err)
	}
	return nil
}
