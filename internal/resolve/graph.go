package resolve

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/native"
	"golang.org/x/sync/errgroup"
)

type ResolveOptions struct {
	Previous        *lockfile.PackLock
	RefreshFloating bool
	// RefreshModules refreshes only the named modules. It is used by
	// `agentpack update SPEC`; exact commit pins remain immutable.
	RefreshModules map[string]bool
	// RecordContentHashes re-fetches packages whose lock entry has no content
	// hash so one can be recorded from freshly downloaded bytes. Without it a
	// package that is already cached stays unverified.
	RecordContentHashes bool
	// RepairCache replaces a cache entry that fails verification with a fresh
	// fetch of the pinned commit instead of failing.
	RepairCache bool
	// Verify checks an existing cache entry. Nil means cache.VerifyPackage.
	Verify func(lockfile.Package) error
	// Notify receives one-line reports about cache entries that were replaced.
	Notify func(message string)
	// Progress reports the package being resolved before potentially slow I/O.
	Progress func(message string)
}

type MaterializeFunc func(ctx context.Context, client *http.Client, source githubsource.Source, displayURL string, forceRefresh bool) (lockfile.Package, error)

type Resolver struct {
	Client      *http.Client
	Tags        TagLister
	Materialize MaterializeFunc
	Restore     cache.RemoteRestoreFunc
}

func NewResolver(ctx context.Context, client *http.Client) Resolver {
	return Resolver{
		Client:      client,
		Tags:        githubTagLister{ctx: ctx, client: client},
		Materialize: cache.MaterializeGitHubTree,
		Restore:     cache.GitHubRestore(ctx, client),
	}
}

func (resolver Resolver) Resolve(ctx context.Context, projectRoot string, project *manifest.Manifest, options ResolveOptions) (lockfile.PackLock, error) {
	fetchCtx, removeTarballs := githubsource.ReuseTarballs(ctx)
	defer removeTarballs()
	lock := lockfile.PackLock{LockfileVersion: lockfile.Version, Meta: lockfile.Meta{Name: project.Name, Version: project.Version}}
	if len(project.Dependencies) == 0 {
		return lock, nil
	}
	if resolver.Materialize == nil {
		resolver.Materialize = cache.MaterializeGitHubTree
	}
	if resolver.Tags == nil {
		resolver.Tags = githubTagLister{ctx: ctx, client: resolver.Client}
	}

	var pathPackages []lockfile.Package
	githubDependencies := make(map[string]manifest.Dependency)
	var transitiveFromPath []dependencyEntry
	for _, key := range sortedDependencyKeys(project.Dependencies) {
		dependency := project.Dependencies[key]
		relative, isPath := dependency.PathValue()
		if strings.HasPrefix(key, cache.LibraryModulePrefix) || !isPath {
			githubDependencies[key] = dependency
			continue
		}
		if options.Progress != nil {
			options.Progress("Copying " + key)
		}
		absolute, err := filepath.Abs(filepath.Join(projectRoot, relative))
		if err != nil {
			return lockfile.PackLock{}, err
		}
		canonical, err := filepath.EvalSymlinks(absolute)
		if err != nil {
			return lockfile.PackLock{}, fmt.Errorf("path dependency %q points to %q which does not exist", key, relative)
		}
		stat, err := os.Stat(canonical)
		if err != nil {
			return lockfile.PackLock{}, fmt.Errorf("inspect path dependency %q at %q: %w", key, canonical, err)
		}
		if !stat.IsDir() {
			return lockfile.PackLock{}, fmt.Errorf("path dependency %q at %q is not a directory", key, canonical)
		}
		cacheKey, commit, destination, digest, err := cache.CopyPackageDirToCache(canonical, "path:"+canonical)
		if err != nil {
			return lockfile.PackLock{}, err
		}
		fileURL := cache.FileURL(canonical)
		pkg, err := cache.ClassifyMaterialized(destination, fileURL, githubsource.Source{Owner: "path", Repo: key, GitRef: githubsource.DefaultGitRef}, commit, cacheKey)
		if err != nil {
			return lockfile.PackLock{}, err
		}
		pkg.ContentHash = digest
		pkg.Module, pkg.Direct = key, true
		pathPackages = append(pathPackages, pkg)
		nested, err := manifest.LoadNestedDependencies(destination)
		if err != nil {
			return lockfile.PackLock{}, err
		}
		for nestedKey, nestedDependency := range nested {
			if _, isNestedPath := nestedDependency.PathValue(); isNestedPath && !strings.HasPrefix(nestedKey, cache.LibraryModulePrefix) {
				return lockfile.PackLock{}, fmt.Errorf("transitive path dependencies are not supported (found in path dep %q)", key)
			}
			transitiveFromPath = append(transitiveFromPath, dependencyEntry{key: nestedKey, dependency: nestedDependency})
		}
	}

	merged := make(map[ModuleID]ModuleConstraints)
	queue := make([]ModuleID, 0, len(githubDependencies)+len(transitiveFromPath))
	queued := make(map[ModuleID]bool)
	direct := make(map[ModuleID]bool)
	if err := seedDependencies(githubDependencies, merged, &queue, queued, direct, true); err != nil {
		return lockfile.PackLock{}, err
	}
	sort.Slice(transitiveFromPath, func(i, j int) bool { return transitiveFromPath[i].key < transitiveFromPath[j].key })
	for _, entry := range transitiveFromPath {
		if err := seedDependency(entry.key, entry.dependency, merged, &queue, queued, direct, false); err != nil {
			return lockfile.PackLock{}, err
		}
	}
	resolved := make(map[ModuleID]lockfile.Package)
	for len(queue) != 0 {
		// Each wave fetches its modules in parallel; their dependencies are
		// then read in queue order, so the result does not depend on timing.
		wave := resolveWave(queue, resolved)
		queue = queue[:0]
		fetched := make([]lockfile.Package, len(wave))
		group, groupCtx := errgroup.WithContext(fetchCtx)
		group.SetLimit(6)
		for index, module := range wave {
			constraints := merged[module]
			if options.Progress != nil {
				options.Progress("Resolving " + string(module))
			}
			group.Go(func() error {
				if id, ok := cache.LibraryID(string(module)); ok {
					pkg, err := resolver.resolveLibrary(groupCtx, id, module, constraints.Exact, options)
					pkg.Direct = direct[module]
					fetched[index] = pkg
					return err
				}
				owner, repo, _ := module.OwnerRepoPath()
				refresh := (options.RefreshFloating || options.RefreshModules[string(module)]) && constraints.Exact == ""
				gitRef, err := effectiveGitRef(constraints, resolver.Tags, owner, repo, module, refresh, options.Previous)
				if err != nil {
					return err
				}
				source := module.GitHubSource(gitRef)
				pkg, err := resolver.Materialize(groupCtx, resolver.Client, source, githubsource.CanonicalTreeURL(source), refresh)
				if err != nil {
					return err
				}
				pkg.Module, pkg.Direct = string(module), direct[module]
				fetched[index], err = resolver.settleContentHash(pkg, options)
				return err
			})
		}
		if err := group.Wait(); err != nil {
			return lockfile.PackLock{}, err
		}
		for index, module := range wave {
			pkg := fetched[index]
			resolved[module] = pkg
			if _, ok := cache.LibraryID(string(module)); ok {
				continue
			}
			destination, err := cache.EntryDir(pkg.CacheKey)
			if err != nil {
				return lockfile.PackLock{}, err
			}
			nested, err := manifest.LoadNestedDependencies(destination)
			if err != nil {
				return lockfile.PackLock{}, err
			}
			for _, key := range sortedDependencyKeys(nested) {
				child, incoming, err := dependencyConstraint(key, nested[key])
				if err != nil {
					return lockfile.PackLock{}, err
				}
				current := merged[child]
				wasExact := current.Exact != ""
				if err := current.Merge(incoming); err != nil {
					return lockfile.PackLock{}, fmt.Errorf("%s (required by %s): %w", child, module, err)
				}
				merged[child] = current
				pinned, done := resolved[child]
				switch resolveEdge(queued[child], done, wasExact, current.Exact, pinned.Commit) {
				case native.ResolveConflict:
					return lockfile.PackLock{}, fmt.Errorf("transitive dependency %q must be at commit %s (required by %s), but is already pinned at %s", child, current.Exact, module, pinned.Commit)
				case native.ResolveRepin:
					if options.Progress != nil {
						options.Progress(fmt.Sprintf("Pinning %s at %s required by %s", child, shortCommit(current.Exact), module))
					}
					delete(resolved, child)
					queue = append(queue, child)
				case native.ResolveEnqueue:
					queued[child] = true
					queue = append(queue, child)
				}
			}
		}
	}
	lock.Packages = append(lock.Packages, pathPackages...)
	for _, pkg := range resolved {
		lock.Packages = append(lock.Packages, pkg)
	}
	sort.Slice(lock.Packages, func(i, j int) bool { return lock.Packages[i].Module < lock.Packages[j].Module })
	return lock, nil
}

func resolveEdge(queued, resolved, wasExact bool, exact, commit string) native.ResolveEdgeAction {
	var flags byte
	if queued {
		flags |= native.ResolveWasQueued
	}
	if resolved {
		flags |= native.ResolveWasResolved
	}
	if wasExact {
		flags |= native.ResolveWasExact
	}
	if action, ok := native.ResolveEdge(flags, exact, commit); ok {
		return action
	}
	if resolved {
		if exact == "" || exact == commit {
			return native.ResolveKeep
		}
		if wasExact {
			return native.ResolveConflict
		}
		return native.ResolveRepin
	}
	if !queued {
		return native.ResolveEnqueue
	}
	return native.ResolveKeep
}

func resolveWave(queue []ModuleID, resolved map[ModuleID]lockfile.Package) []ModuleID {
	var pending strings.Builder
	wave := make([]ModuleID, 0, len(queue))
	for _, module := range queue {
		if _, done := resolved[module]; !done {
			wave = append(wave, module)
		}
	}
	if len(wave) < 2 {
		return wave
	}
	for _, module := range wave {
		if strings.ContainsRune(string(module), 0) {
			pending.Reset()
			break
		}
		pending.WriteString(string(module))
		pending.WriteByte(0)
	}
	if pending.Len() != 0 {
		if modules, ok := native.ResolveWave(pending.String()); ok {
			wave = wave[:0]
			for _, module := range modules {
				wave = append(wave, ModuleID(module))
			}
			return wave
		}
	}
	unique := wave[:0]
	for _, module := range wave {
		if !slices.Contains(unique, module) {
			unique = append(unique, module)
		}
	}
	return unique
}

// settleContentHash decides the content hash of a materialized package. A hash
// already in the lock for the same cache key always wins and the cache must
// match it; a new hash is only ever taken from bytes fetched in this run.
func (resolver Resolver) settleContentHash(pkg lockfile.Package, options ResolveOptions) (lockfile.Package, error) {
	expected := ""
	if options.Previous != nil {
		for _, previous := range options.Previous.Packages {
			if previous.CacheKey != pkg.CacheKey {
				continue
			}
			// Same slot means same repository, path and commit: keep the
			// entry's URL as locked so an unchanged pin rewrites nothing.
			if previous.URL != "" {
				pkg.URL = previous.URL
			}
			if previous.ContentHash != "" {
				expected = previous.ContentHash
				break
			}
		}
	}
	fetched := pkg.ContentHash
	notify := func(format string, arguments ...any) {
		if options.Notify != nil {
			options.Notify(fmt.Sprintf(format, arguments...))
		}
	}
	switch {
	case expected != "" && fetched != "":
		if fetched == expected {
			pkg.ContentHash = expected
			return pkg, nil
		}
		if out, err := cache.EntryDir(pkg.CacheKey); err == nil {
			_ = os.RemoveAll(out)
		}
		pkg.ContentHash = expected
		return pkg, &cache.IntegrityError{Package: pkg, Expected: expected, Actual: fetched, Fetched: true}
	case expected != "":
		pkg.ContentHash = expected
		verify := options.Verify
		if verify == nil {
			verify = cache.VerifyPackage
		}
		err := verify(pkg)
		var mismatch *cache.IntegrityError
		if !options.RepairCache || !errors.As(err, &mismatch) {
			return pkg, err
		}
		if _, _, err := cache.RefetchPackage(pkg, resolver.Restore); err != nil {
			return pkg, err
		}
		notify("%s", mismatch.Repaired())
		return pkg, nil
	case fetched == "" && options.RecordContentHashes:
		digest, replaced, err := cache.RefetchPackage(pkg, resolver.Restore)
		if err != nil {
			return pkg, err
		}
		if replaced {
			notify("cache entry for %s differed from commit %s as fetched now and was replaced", pkg.Module, pkg.Commit)
		}
		pkg.ContentHash = digest
	}
	return pkg, nil
}

func seedDependencies(dependencies map[string]manifest.Dependency, merged map[ModuleID]ModuleConstraints, queue *[]ModuleID, queued, direct map[ModuleID]bool, isDirect bool) error {
	for _, key := range sortedDependencyKeys(dependencies) {
		if err := seedDependency(key, dependencies[key], merged, queue, queued, direct, isDirect); err != nil {
			return err
		}
	}
	return nil
}

func seedDependency(key string, dependency manifest.Dependency, merged map[ModuleID]ModuleConstraints, queue *[]ModuleID, queued, direct map[ModuleID]bool, isDirect bool) error {
	module, incoming, err := dependencyConstraint(key, dependency)
	if err != nil {
		return err
	}
	current := merged[module]
	if err := current.Merge(incoming); err != nil {
		return err
	}
	merged[module] = current
	if !queued[module] {
		queued[module] = true
		*queue = append(*queue, module)
	}
	if isDirect {
		direct[module] = true
	}
	return nil
}

func dependencyConstraint(key string, dependency manifest.Dependency) (ModuleID, ModuleConstraints, error) {
	base, keyRef, hasRef := SplitModuleAtRef(key)
	module, err := ParseModuleID(base)
	if err != nil {
		return "", ModuleConstraints{}, err
	}
	if _, ok := cache.LibraryID(string(module)); ok {
		t := dependency.Table
		if key != base || hasRef || t == nil || t.Path != nil || t.Tag != nil || t.Branch != nil || t.Version != nil {
			return "", ModuleConstraints{}, fmt.Errorf("Library dependencies require an empty table or an exact commit")
		}
		if t.Commit == nil {
			return module, ModuleConstraints{}, nil
		}
		if !cache.IsLibraryCommit(*t.Commit) {
			return "", ModuleConstraints{}, fmt.Errorf("Library dependencies require a 64-digit lowercase commit")
		}
		return module, ModuleConstraints{Exact: *t.Commit}, nil
	}
	constraints, err := ConstraintsFromDependency(dependency, keyRef, hasRef)
	return module, constraints, err
}

func effectiveGitRef(constraints ModuleConstraints, tags TagLister, owner, repo string, module ModuleID, refresh bool, previous *lockfile.PackLock) (string, error) {
	if constraints.Exact != "" {
		return constraints.Exact, nil
	}
	if !refresh && previous != nil {
		for _, pkg := range previous.Packages {
			if pkg.Module == string(module) && previousSatisfies(constraints, tags, owner, repo, pkg.Commit) {
				return pkg.Commit, nil
			}
		}
	}
	return constraints.PickGitRef(tags, owner, repo, refresh)
}

// versionTag matches tag-like refs such as v0.2.0 or 1.4; names like dev or
// main are treated as branches.
var versionTag = regexp.MustCompile(`^v?[0-9]+(\.[0-9]+)+([-+].*)?$`)

// previousSatisfies reports whether a locked commit still answers the
// manifest's version or version-like tag. A version that now names another commit (the
// manifest moved from v0.1.0 to v0.2.0) is resolved again; branches and other
// refs keep their locked commit until refreshed, without a network request.
// When tags cannot be listed the locked commit is kept, so an offline lock
// stays reproducible.
func previousSatisfies(constraints ModuleConstraints, tags TagLister, owner, repo, commit string) bool {
	if (len(constraints.Semver) == 0 && !versionTag.MatchString(constraints.Tag)) || tags == nil {
		return true
	}
	listed, err := tags.ListTags(owner, repo, false)
	if err != nil {
		return true
	}
	name, err := constraints.PickGitRef(tags, owner, repo, false)
	if err != nil {
		return true
	}
	for _, tag := range listed {
		if tag.Name == name {
			return strings.EqualFold(tag.SHA, commit)
		}
	}
	return true
}

func sortedDependencyKeys(dependencies map[string]manifest.Dependency) []string {
	keys := make([]string, 0, len(dependencies))
	for key := range dependencies {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

type githubTagLister struct {
	ctx    context.Context
	client *http.Client
}

type dependencyEntry struct {
	key        string
	dependency manifest.Dependency
}

func (lister githubTagLister) ListTags(owner, repo string, forceRefresh bool) ([]Tag, error) {
	tags, err := githubsource.ListTags(lister.ctx, lister.client, owner, repo, forceRefresh)
	if err != nil {
		return nil, err
	}
	result := make([]Tag, len(tags))
	for index, tag := range tags {
		result[index] = Tag{Name: tag.Name, SHA: tag.SHA}
	}
	return result, nil
}

func shortCommit(commit string) string {
	if len(commit) > 12 {
		return commit[:12]
	}
	return commit
}

func (resolver Resolver) resolveLibrary(ctx context.Context, id string, module ModuleID, commit string, options ResolveOptions) (lockfile.Package, error) {
	var pkg lockfile.Package
	refresh := options.RefreshFloating || options.RefreshModules[string(module)]
	if options.Previous != nil {
		for _, previous := range options.Previous.Packages {
			if previous.Module == string(module) && (commit != "" && previous.Commit == commit || commit == "" && !refresh) {
				pkg = previous
				break
			}
		}
	}
	if pkg.Module == "" {
		var err error
		pkg, err = cache.LookupLibrary(ctx, id, commit, commit == "")
		if err != nil {
			return pkg, err
		}
	}
	if err := cache.CheckLockEntries(lockfile.PackLock{Packages: []lockfile.Package{pkg}}); err != nil {
		return pkg, err
	}
	restore := cache.GitHubRestore(ctx, resolver.Client)
	verify := options.Verify
	if verify == nil {
		verify = cache.VerifyPackage
	}
	ready, err := cache.EnsureLockCachedVerifying(pkg, restore, verify)
	var mismatch *cache.IntegrityError
	if options.RepairCache && errors.As(err, &mismatch) && !mismatch.Fetched {
		_, _, err = cache.RefetchPackage(pkg, restore)
		ready = err == nil
		if ready && options.Notify != nil {
			options.Notify(mismatch.Repaired())
		}
	}
	if err == nil && !ready {
		err = fmt.Errorf("Library package unavailable; retry after replication")
	}
	return pkg, err
}
