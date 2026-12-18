package sync

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/resolve"
	"github.com/olegpustovit/agentpack/internal/staging"
)

type Service struct {
	// WorkspaceRoot supplies the checkout for edits to a folded definition.
	WorkspaceRoot string
	Client        *http.Client
	// Notify receives one-line integrity reports. Nil writes them to stderr.
	Notify func(message string)
	// Info receives lines that report what a command did and need no action.
	// Nil drops them, which is what --quiet asks for.
	Info func(message string)
	// Progress reports work about to perform potentially slow I/O.
	Progress func(message string)
	// Step names the sync step running now when SyncOptions.Progress is nil.
	Step func(message string)
}
type SyncOptions struct {
	DryRun, VerifyOnly, UpdateLock bool
	// Repair re-fetches cache entries that fail content verification.
	Repair bool
	// Frozen restores exact locked cache inputs and rebuilds staging without
	// re-resolving pins or rewriting pack.lock. Missing locked inputs fail.
	Frozen bool
	// AllowMissingLock rebuilds an empty staging generation when a transaction rolls back its first lock.
	AllowMissingLock bool
	Mode             string
	Target           *base.Target
	// WorkspaceRoot selects checkout inputs (.agents); empty means projectRoot.
	WorkspaceRoot string
	// EjectedFiles marks generated checkout files that must not become inputs to their replacement.
	EjectedFiles map[string]struct{}
	reviewed     *reviewedSync
	// StrictExternal refuses Cursor/Agy workspace overlay writes.
	StrictExternal bool
	// Progress, when set, names the step about to run.
	Progress func(step string)
}

func (options SyncOptions) step(name string) {
	if options.Progress != nil {
		options.Progress(name)
	}
}

// verifier picks how a package already in the cache is checked: a launch may
// reuse an earlier proof, an explicit sync hashes the content.
func (options SyncOptions) verifier() func(lockfile.Package) error {
	if options.Target != nil && !options.Repair && !envEnabled(FullVerifyEnv) {
		return cache.VerifyPackageIncremental
	}
	return cache.VerifyPackage
}

// removeOrphans is a variable so a test can hold it open.
var removeOrphans = staging.RemoveOrphanedProjectDirectories

const tidyWait = 200 * time.Millisecond

// LockOptions tunes the commands that are allowed to add records to pack.lock.
type LockOptions struct {
	Refresh bool
	// AllowUnpinnedMCP records an MCP server as unpinned when its registry
	// cannot be asked for an exact version, instead of failing.
	AllowUnpinnedMCP bool
}
type SyncResult struct {
	Skills, Plugins, Shadowed, IndexEntries int
	Mode                                    mode.Effective
	Warnings                                []string
}

// A stalled server must fail the command, not hang it: headers within 20 s,
// and a whole request (a large tarball included) within 3 minutes.
func NewService() Service {
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.ResponseHeaderTimeout = responseHeaderTimeout
	return Service{Client: &http.Client{Transport: transport, Timeout: 3 * time.Minute}}
}

// responseHeaderTimeout is a variable so a test can stall a server without waiting 20 s.
var responseHeaderTimeout = 20 * time.Second

func (service Service) client() *http.Client {
	if service.Client != nil {
		return service.Client
	}
	return http.DefaultClient
}
func (service Service) notify(format string, arguments ...any) {
	message := fmt.Sprintf(format, arguments...)
	if service.Notify != nil {
		service.Notify(message)
		return
	}
	fmt.Fprintln(os.Stderr, "warning: "+message)
}

// resolveRun says who is resolving. Only an explicit run may change the pins
// of entries that are already locked; an implicit one (sync, launch) keeps them.
type resolveRun struct {
	options resolve.ResolveOptions
	pinMode mcpPinMode
	// explicit marks lock, add, remove and update: they always write the lock.
	explicit bool
	// regenerate lets `agentpack lock` replace a lock it cannot parse.
	regenerate       bool
	allowUnpinnedMCP bool
	// softMCP leaves a server without a record, with a notice, when its
	// registry cannot be reached, instead of failing the command.
	softMCP bool
	primed  []lockfile.Package
	// progress overrides Service.Progress for this run.
	progress func(string)
}

// resolveAndSave is the resolve step of remove: it records missing content
// hashes and keeps MCP records as they are.
func (service Service) resolveAndSave(ctx context.Context, projectRoot string, project *manifest.Manifest, refresh bool, primed []lockfile.Package) (lockfile.PackLock, error) {
	return service.resolve(ctx, projectRoot, project, resolveRun{options: resolve.ResolveOptions{RefreshFloating: refresh, RecordContentHashes: true}, explicit: true, primed: primed})
}

// resolveAdded is the resolve step of add. It also records the MCP servers
// the project now stages, which include the ones the new package brings. A
// registry that cannot be reached does not undo the add: that server stays
// unrecorded and runs as written until `agentpack lock` pins it.
func (service Service) resolveAdded(ctx context.Context, projectRoot string, project *manifest.Manifest, primed []lockfile.Package) (lockfile.PackLock, error) {
	lock, err := service.resolve(ctx, projectRoot, project, resolveRun{options: resolve.ResolveOptions{RecordContentHashes: true}, pinMode: mcpResolve, softMCP: true, explicit: true, primed: primed})
	if err == nil {
		service.reportMCPServers(lock)
	}
	return lock, err
}

func (service Service) resolve(ctx context.Context, projectRoot string, project *manifest.Manifest, run resolveRun) (lockfile.PackLock, error) {
	current, err := loadLockFile(projectRoot)
	saved, err := service.resolveFile(ctx, projectRoot, project, run, current, err)
	return saved.lock, err
}

// resolveFile resolves against current, the pack.lock the caller read (readErr
// is that read's error), and returns the lock now on disk without reading it.
func (service Service) resolveFile(ctx context.Context, projectRoot string, project *manifest.Manifest, run resolveRun, current lockFile, readErr error) (lockFile, error) {
	previous, err := current.lock, readErr
	exists := err == nil
	switch {
	case err == nil:
	case os.IsNotExist(rootCause(err)):
		previous = lockfile.PackLock{}
	case run.regenerate && !errors.Is(err, lockfile.ErrContentHash) && !errors.As(err, new(*cache.LockEntryError)):
		service.notify("the existing pack.lock could not be read and is regenerated from agentpack.toml; pins it held are resolved again (%v)", err)
		previous = lockfile.PackLock{}
	default:
		return lockFile{}, err
	}
	locked := previous
	locked.Packages = append([]lockfile.Package(nil), previous.Packages...)
	unverified := make(map[string]bool)
	for _, pkg := range previous.Packages {
		if pkg.CacheKey != "" && pkg.ContentHash == "" {
			unverified[pkg.CacheKey] = true
		}
	}
	for _, pkg := range run.primed {
		var kept []lockfile.Package
		for _, current := range previous.Packages {
			if current.Module != pkg.Module {
				kept = append(kept, current)
			}
		}
		previous.Packages = append(kept, pkg)
	}
	options := run.options
	options.Previous = &previous
	options.Notify = func(message string) { service.notify("%s", message) }
	options.Progress = service.Progress
	if run.progress != nil {
		options.Progress = run.progress
	}
	resolved, err := resolve.NewResolver(ctx, service.client()).Resolve(ctx, paths.FoldedPathBase(projectRoot, service.WorkspaceRoot), project, options)
	if err != nil {
		return lockFile{}, err
	}
	resolved.Config = locked.Config
	if resolved.MCPServers, err = service.settleMCPServers(ctx, projectRoot, project, resolved, locked.MCPServers, run.pinMode, run.allowUnpinnedMCP, run.softMCP); err != nil {
		return lockFile{}, err
	}
	// An implicit run leaves the file alone unless what it records changed.
	saved := current
	if run.explicit || !exists || !sameLock(locked, resolved) {
		data, err := resolved.SaveBytes(projectRoot)
		if err == nil {
			saved, err = parseLockFile(projectRoot, data, cache.CheckLockEntries)
		}
		if err != nil {
			return lockFile{}, err
		}
	}
	if exists {
		for _, change := range lockChanges(locked, resolved, !run.explicit) {
			service.notify("pack.lock: %s", change)
		}
	}
	recorded := 0
	for _, pkg := range resolved.Packages {
		if pkg.ContentHash != "" && unverified[pkg.CacheKey] {
			recorded++
		}
	}
	if recorded != 0 {
		service.notify("recorded content hashes for %d package(s) in %s that had none", recorded, paths.LockPath(projectRoot))
	}
	return saved, nil
}

// LockWithOptions resolves the manifest, records a content hash for every
// package, and pins the MCP servers the project stages.
func (service Service) LockWithOptions(ctx context.Context, projectRoot string, options LockOptions) (lockfile.PackLock, error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return lockfile.PackLock{}, err
	}
	project, err := manifest.Load(projectRoot)
	if err != nil {
		return lockfile.PackLock{}, err
	}
	if project == nil {
		return lockfile.PackLock{}, fmt.Errorf("agentpack.toml required")
	}
	pinMode := mcpResolve
	if options.Refresh {
		pinMode = mcpRefresh
	}
	lock, err := service.resolve(ctx, projectRoot, project, resolveRun{options: resolve.ResolveOptions{RefreshFloating: options.Refresh, RecordContentHashes: true}, pinMode: pinMode, explicit: true, regenerate: true, allowUnpinnedMCP: options.AllowUnpinnedMCP})
	if err == nil {
		service.reportMCPServers(lock)
	}
	return lock, err
}

// Update refreshes every floating dependency when specs is empty. Otherwise it
// refreshes only the requested direct dependencies, using their manifest pins.
func (service Service) Update(ctx context.Context, projectRoot string, specs []string) (lockfile.PackLock, error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return lockfile.PackLock{}, err
	}
	project, err := manifest.Load(projectRoot)
	if err != nil {
		return lockfile.PackLock{}, err
	}
	if project == nil {
		return lockfile.PackLock{}, fmt.Errorf("agentpack.toml required")
	}
	refresh := len(specs) == 0
	modules := make(map[string]bool, len(specs))
	for _, spec := range specs {
		module, err := ResolveRemoveSpec(paths.FoldedPathBase(projectRoot, service.WorkspaceRoot), spec, project)
		if err != nil {
			return lockfile.PackLock{}, err
		}
		modules[module] = true
	}
	pinMode := mcpCarry
	if refresh {
		pinMode = mcpRefresh
	}
	return service.resolve(ctx, projectRoot, project, resolveRun{options: resolve.ResolveOptions{RefreshFloating: refresh, RefreshModules: modules, RecordContentHashes: true}, pinMode: pinMode, explicit: true})
}

// Add records a package in agentpack.toml and locks it; staging is lazy. When
// either fails, agentpack.toml and pack.lock are left exactly as they were.
func (service Service) Add(ctx context.Context, projectRoot, spec string) (lockfile.Package, error) {
	restore, err := KeepProjectFiles(projectRoot)
	if err != nil {
		return lockfile.Package{}, err
	}
	pkg, err := service.add(ctx, projectRoot, spec)
	if err != nil {
		if restoreErr := restore(); restoreErr != nil {
			return pkg, errors.Join(err, fmt.Errorf("restore agentpack.toml and pack.lock: %w", restoreErr))
		}
	}
	return pkg, err
}

func (service Service) add(ctx context.Context, projectRoot, spec string) (lockfile.Package, error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return lockfile.Package{}, err
	}
	if err := ensureProjectFiles(projectRoot); err != nil {
		return lockfile.Package{}, err
	}
	pathBase := paths.FoldedPathBase(projectRoot, service.WorkspaceRoot)
	if source, ok := existingPath(pathBase, spec); ok && !strings.HasPrefix(spec, cache.LibraryModulePrefix) {
		name := filepath.Base(source)
		relative, err := filepath.Rel(pathBase, source)
		if err != nil {
			return lockfile.Package{}, err
		}
		if err := manifest.AppendPathDependency(projectRoot, name, filepath.ToSlash(relative)); err != nil {
			return lockfile.Package{}, err
		}
		project, err := manifest.Load(projectRoot)
		if err != nil {
			return lockfile.Package{}, err
		}
		lock, err := service.resolveAdded(ctx, projectRoot, project, nil)
		if err != nil {
			return lockfile.Package{}, err
		}
		// The copy is this add's fetch; a path has no shorthand to alias.
		pkg := findPackage(lock, name)
		record := cache.EntryRecord{Kind: pkg.Kind, SourceURL: pkg.URL, Owner: pkg.Owner, Repo: pkg.Repo, Path: pkg.Path, Commit: pkg.Commit, FetchedAtUnix: time.Now().Unix()}
		return pkg, cache.UpsertEntry(pkg.CacheKey, record, nil)
	}
	resolved, err := NewAddResolver(service.client()).Resolve(ctx, pathBase, spec)
	if err != nil {
		return lockfile.Package{}, err
	}
	if strings.HasPrefix(resolved.Package.Module, cache.LibraryModulePrefix) {
		workspace := service.WorkspaceRoot
		if workspace == "" {
			workspace = projectRoot
		}
		if err := checkLibraryInstall(projectRoot, workspace, resolved.Package); err != nil {
			return lockfile.Package{}, err
		}
	}
	key := cache.DependencyKey(resolved.Package.Module, resolved.Package.Owner, resolved.Package.Repo, resolved.Package.Path)
	if err := manifest.AppendDependencyPin(projectRoot, key, resolved.GitRef); err != nil {
		return lockfile.Package{}, err
	}
	if err := RecordFetched(resolved.Package, resolved.Shorthand); err != nil {
		return lockfile.Package{}, err
	}
	project, err := manifest.Load(projectRoot)
	if err != nil {
		return lockfile.Package{}, err
	}
	lock, err := service.resolveAdded(ctx, projectRoot, project, []lockfile.Package{resolved.Package})
	if err != nil {
		return lockfile.Package{}, err
	}
	return findPackage(lock, key), nil
}
func (service Service) Remove(ctx context.Context, projectRoot, spec string) (string, error) {
	project, err := manifest.Load(projectRoot)
	if err != nil {
		return "", err
	}
	if project == nil {
		return "", fmt.Errorf("agentpack.toml required")
	}
	key, err := ResolveRemoveSpec(paths.FoldedPathBase(projectRoot, service.WorkspaceRoot), spec, project)
	if err != nil {
		return "", err
	}
	if err := manifest.RemoveDependencyEntry(projectRoot, key); err != nil {
		return "", err
	}
	if project, err = manifest.Load(projectRoot); err != nil {
		return "", err
	}
	_, err = service.resolveAndSave(ctx, projectRoot, project, false, nil)
	return key, err
}

// Sync holds the definition mutation lock unless it only reads (DryRun,
// VerifyOnly) or ctx already carries it (see LockDefinition).
func (service Service) Sync(ctx context.Context, projectRoot string, options SyncOptions) (SyncResult, error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return SyncResult{}, err
	}
	if !options.DryRun && !options.VerifyOnly {
		held, release, err := LockDefinition(ctx, projectRoot)
		if err != nil {
			return SyncResult{}, err
		}
		defer release()
		ctx = held
	}
	file, err := loadLockFile(projectRoot)
	result, _, err := service.sync(ctx, projectRoot, options, file, err)
	return result, err
}

// sync is Sync on file, the pack.lock its caller read under the lock (readErr
// is that read's error). It returns the lock it staged.
func (service Service) sync(ctx context.Context, projectRoot string, options SyncOptions, file lockFile, readErr error) (SyncResult, lockFile, error) {
	var project *manifest.Manifest
	var err error
	if options.reviewed != nil {
		project = options.reviewed.manifest
	} else {
		project, err = manifest.Load(projectRoot)
	}
	if err != nil {
		return SyncResult{}, file, err
	}
	if options.Progress == nil {
		options.Progress = service.Step
	}
	verify := options.verifier()
	// Entries installed before this sync are already in the index; only the
	// ones it fetches (here or while resolving) are recorded.
	cached := map[string]bool{}
	if root, err := paths.CacheDir(); err == nil {
		entries, _ := os.ReadDir(root)
		for _, entry := range entries {
			cached[entry.Name()] = true
		}
	}
	if !options.DryRun && !options.Frozen && project != nil && len(project.Dependencies) != 0 {
		// sync verifies what the lock already pins. It records a content hash
		// only for content it has to download, and adds no MCP records.
		// --update-lock is the one way it re-resolves on purpose.
		options.step("resolving dependencies")
		resolveOptions := resolve.ResolveOptions{RefreshFloating: options.UpdateLock, RepairCache: options.Repair, Verify: verify}
		service.WorkspaceRoot = options.WorkspaceRoot
		run := resolveRun{options: resolveOptions, explicit: options.UpdateLock, progress: options.Progress}
		if file, err = service.resolveFile(ctx, projectRoot, project, run, file, readErr); err != nil {
			return SyncResult{}, file, err
		}
		readErr = nil
		// Resolving just checked every package; a second pass reads it all again.
		verify = func(lockfile.Package) error { return nil }
	}
	if os.IsNotExist(rootCause(readErr)) && (options.Target != nil && !options.Frozen || options.AllowMissingLock) {
		file, readErr = lockFile{lock: lockfile.EmptyForProject(projectRoot), digest: missingDigest}, nil
	}
	if readErr != nil {
		return SyncResult{}, file, readErr
	}
	lock := file.lock
	workspace := options.WorkspaceRoot
	if workspace == "" {
		workspace = projectRoot
	}
	effective, err := resolveMode(workspace, project, &lock, options.Mode)
	if err != nil {
		return SyncResult{}, file, err
	}
	result := SyncResult{Skills: lock.SkillCount(), Plugins: lock.PluginCount(), Shadowed: staging.PlanPackOverlay(lock).ShadowedCount(), Mode: effective}
	if options.DryRun {
		return result, file, nil
	}
	for _, pkg := range lock.Packages {
		if pkg.CacheKey == "" {
			continue
		}
		options.step("verifying " + pkg.Module)
		restore := cache.GitHubRestore(ctx, service.client())
		fetched := !cached[pkg.CacheKey]
		ready, err := cache.EnsureLockCachedVerifying(pkg, restore, verify)
		var mismatch *cache.IntegrityError
		if !options.Frozen && options.Repair && errors.As(err, &mismatch) && !mismatch.Fetched {
			fetched = true
			if _, _, err = cache.RefetchPackage(pkg, restore); err == nil {
				service.notify("%s", mismatch.Repaired())
				ready, err = cache.EnsureLockCached(pkg, restore)
			}
		}
		if err != nil {
			return result, file, err
		}
		if !ready {
			if options.Frozen || strings.HasPrefix(pkg.Module, cache.LibraryModulePrefix) {
				return result, file, fmt.Errorf("cache missing and source unavailable for %s", pkg.Module)
			}
			result.Warnings = append(result.Warnings, fmt.Sprintf("%s %s: cache missing and source unavailable", pkg.Kind, pkg.CacheKey))
		}
		if !fetched || !ready {
			continue
		}
		record := cache.EntryRecord{Kind: pkg.Kind, SourceURL: pkg.URL, Owner: pkg.Owner, Repo: pkg.Repo, Path: pkg.Path, Commit: pkg.Commit, FetchedAtUnix: time.Now().Unix()}
		if err := cache.UpsertEntry(pkg.CacheKey, record, nil); err != nil {
			return result, file, err
		}
	}
	if err := service.checkLockRecords(projectRoot, project, lock); err != nil {
		return result, file, err
	}
	pipeline := staging.Pipeline{
		ProjectRoot:    projectRoot,
		WorkspaceRoot:  options.WorkspaceRoot,
		Lock:           lock,
		Manifest:       project,
		Mode:           effective,
		EjectedFiles:   options.EjectedFiles,
		Target:         options.Target,
		StrictExternal: options.StrictExternal,
		Info:           service.Info,
	}
	if options.Target != nil {
		pipeline.Info = nil
	}
	drift, recorded, driftErr := pipeline.StagedDrift(options.VerifyOnly)
	if driftErr != nil {
		return result, file, driftErr
	}
	if options.VerifyOnly {
		switch {
		case !recorded:
			err = fmt.Errorf("cannot verify staging: no sync by this version of agentpack has recorded what it staged for mode %q; run `agentpack sync` once", effective.Name())
		case len(drift) != 0:
			err = &staging.DriftError{Changes: drift}
		default:
			err = pipeline.Verify()
		}
	} else if fresh, freshErr := service.stagingIsCurrent(pipeline, options, recorded && len(drift) == 0 && options.reviewed == nil, file.digest); freshErr != nil {
		return result, file, freshErr
	} else if fresh {
		tidyTempDirectories(projectRoot, false, "")
	} else {
		if len(drift) != 0 {
			shown := append([]string(nil), drift...)
			if len(shown) > 5 {
				shown = append(shown[:5], fmt.Sprintf("and %d more", len(drift)-5))
			}
			for index, change := range shown {
				// "modified  /path" is aligned for a list; use one space in a sentence.
				if kind, path, found := strings.Cut(change, " "); found {
					shown[index] = kind + " " + strings.TrimLeft(path, " ")
				}
			}
			service.notify("%d staged file(s) changed since the last sync and were replaced from the verified cache: %s", len(drift), strings.Join(shown, "; "))
		}
		options.step("waiting for another rebuild of this project")
		publisher, lockErr := staging.AcquirePublisher(ctx, projectRoot, effective.Name())
		if lockErr != nil {
			return result, file, lockErr
		}
		generation, generationErr := paths.BeginStagingGeneration(projectRoot, effective.Name())
		if generationErr != nil {
			publisher.Unlock()
			return result, file, generationErr
		}
		cleanup := func() { generation.Abort(); publisher.Unlock() }
		prepared := false
		defer func() {
			if !prepared {
				cleanup()
			}
		}()
		options.step("staging skills, commands and MCP config")
		// Rebuild verifies what it staged before returning.
		if _, err := pipeline.Rebuild(); err != nil {
			return result, file, err
		}
		publish := func() error {
			in, err := readInputs(projectRoot, workspace, effective, options.Target, file.digest)
			if err != nil {
				return err
			}
			digest, err := in.materialized(workspace, options.Target)
			if err != nil {
				return err
			}
			if err := writeMaterializationDigest(projectRoot, effective.Name(), options.Target, digest); err != nil {
				return err
			}
			if options.Target == nil {
				if err := writeSyncedDigest(projectRoot, effective.Name(), in.synced(digest)); err != nil {
					return err
				}
			}
			if err := generation.Commit(); err != nil {
				return err
			}
			tidyTempDirectories(projectRoot, options.Target != nil, effective.Name())
			return nil
		}
		if options.reviewed != nil {
			if err := options.reviewed.verify(pipeline); err != nil {
				return result, file, err
			}
			options.reviewed.stages = append(options.reviewed.stages, reviewedStage{publish: publish, cleanup: cleanup})
			prepared = true
			return result, file, nil
		}
		err = publish()
	}
	if err != nil {
		return result, file, err
	}
	keys, err := cache.ListKeys()
	result.IndexEntries = len(keys)
	return result, file, err
}

// SyncForLaunchOptions verifies or stages the selected harness before launch.
func (service Service) SyncForLaunchOptions(ctx context.Context, projectRoot string, options SyncOptions) (mode.Effective, bool, error) {
	if options.Target == nil {
		return mode.Effective{}, false, fmt.Errorf("launch sync requires a target")
	}
	target := *options.Target
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return mode.Effective{}, false, err
	}
	ctx, release, err := LockDefinition(ctx, projectRoot)
	if err != nil {
		return mode.Effective{}, false, err
	}
	defer release()
	project, err := manifest.Load(projectRoot)
	if err != nil {
		return mode.Effective{}, false, err
	}
	// Pin validation on a verified launch should not load the native PM.
	file, readErr := loadLockFileChecking(projectRoot, cache.CheckLockEntriesGo)
	used, err := file, readErr
	if os.IsNotExist(rootCause(err)) {
		used, err = lockFile{lock: lockfile.EmptyForProject(projectRoot), digest: missingDigest}, nil
	}
	if err != nil {
		return mode.Effective{}, false, err
	}
	lock := used.lock
	workspace := options.WorkspaceRoot
	if workspace == "" {
		workspace = projectRoot
	}
	effective, err := resolveMode(workspace, project, &lock, options.Mode)
	if err != nil {
		return mode.Effective{}, false, err
	}
	pending, err := (staging.Pipeline{ProjectRoot: projectRoot, WorkspaceRoot: workspace, Mode: effective, Target: &target}).RebuildPending()
	if err != nil {
		return mode.Effective{}, false, err
	}
	options.step("checking for changes")
	if err := selectLaunchGeneration(projectRoot, effective.Name(), target); err != nil {
		return mode.Effective{}, false, err
	}
	current, err := launchDigest(projectRoot, workspace, effective, target, used)
	if err != nil {
		return mode.Effective{}, false, err
	}
	if stored, found, err := ReadLaunchDigest(projectRoot, effective.Name(), target); err != nil {
		return mode.Effective{}, false, err
	} else if found && stored == current && !pending {
		// Nothing is staged on this path, so the harness keeps the tree built
		// by the last full sync. The digest above already covers the cache
		// metadata; hashing the content again is opt-in.
		verifyCache := cache.VerifyLockCacheLayout
		if envEnabled(FullVerifyEnv) {
			verifyCache = cache.VerifyLockCacheIntegrity
		}
		pipeline := staging.Pipeline{
			ProjectRoot: projectRoot, WorkspaceRoot: workspace, Lock: lock, Manifest: project,
			Mode: effective, Target: &target, StrictExternal: options.StrictExternal,
		}
		if verifyCache(lock) == nil && pipeline.Verify() == nil {
			if err := service.checkLockRecords(projectRoot, project, lock); err != nil {
				return mode.Effective{}, false, err
			}
			return effective, true, nil
		}
	}
	result, staged, err := service.sync(ctx, projectRoot, SyncOptions{
		Mode: effective.Name(), Target: &target,
		WorkspaceRoot: workspace, StrictExternal: options.StrictExternal, Progress: options.Progress,
	}, file, readErr)
	if err != nil {
		return mode.Effective{}, false, err
	}
	effective = result.Mode
	digest, err := launchDigest(projectRoot, workspace, effective, target, staged)
	if err != nil {
		return mode.Effective{}, false, err
	}
	if err := WriteLaunchDigest(projectRoot, effective.Name(), target, digest); err != nil {
		return mode.Effective{}, false, err
	}
	return effective, false, nil
}

// resolveMode validates the selected mode against what staging will read: the
// lock, the manifest and the workspace's .agents directory.
func resolveMode(workspace string, project *manifest.Manifest, lock *lockfile.PackLock, name string) (mode.Effective, error) {
	if name == "" {
		name = mode.DefaultName
	}
	definition := mode.ImplicitDefault()
	if project != nil {
		var found bool
		definition, found = project.ModeDefinition(name)
		if !found {
			return mode.Effective{}, fmt.Errorf("unknown mode: %s", name)
		}
	} else if name != mode.DefaultName {
		return mode.Effective{}, fmt.Errorf("unknown mode: %s", name)
	}
	catalog, err := BuildCapabilityCatalog(workspace, lock, project)
	if err != nil {
		return mode.Effective{}, fmt.Errorf("build mode capability catalog: %w", err)
	}
	return mode.NewEffective(name, definition, catalog)
}
func ensureProjectFiles(root string) error {
	if project, err := manifest.Load(root); err != nil {
		return err
	} else if project != nil {
		return nil
	}
	name := filepath.Base(root)
	if err := manifest.WriteStub(root, name, "0.0.1"); err != nil {
		return err
	}
	if _, err := os.Stat(paths.LockPath(root)); os.IsNotExist(err) {
		return lockfile.Init(root, name, "0.0.1")
	}
	return nil
}
func existingPath(root, spec string) (string, bool) {
	path := spec
	if !filepath.IsAbs(path) {
		path = filepath.Join(root, path)
	}
	canonical, err := filepath.EvalSymlinks(path)
	if err != nil {
		return "", false
	}
	info, err := os.Stat(canonical)
	return canonical, err == nil && info.IsDir()
}
func findPackage(lock lockfile.PackLock, module string) lockfile.Package {
	for _, pkg := range lock.Packages {
		if pkg.Module == module {
			return pkg
		}
	}
	return lockfile.Package{}
}
func rootCause(err error) error {
	for err != nil {
		unwrapped, ok := err.(interface{ Unwrap() error })
		if !ok || unwrapped.Unwrap() == nil {
			return err
		}
		err = unwrapped.Unwrap()
	}
	return nil
}

// stagingIsCurrent reports whether a plain sync can keep the published staging:
// the cache was verified above and staging matches its record (unchanged),
// and nothing it is built from has changed since the last full sync.
func (service Service) stagingIsCurrent(pipeline staging.Pipeline, options SyncOptions, unchanged bool, lockDigest string) (bool, error) {
	if options.Target != nil || !unchanged {
		return false, nil
	}
	// The cheap drift check above compares sizes and times; keeping staging
	// needs every staged file's content to match its record.
	if drift, recorded, err := pipeline.StagedDrift(true); err != nil || !recorded || len(drift) != 0 {
		return false, err
	}
	if pending, err := pipeline.RebuildPending(); err != nil || pending {
		return false, err
	}
	stored, root, found, err := readSyncedDigest(pipeline.ProjectRoot, pipeline.Mode.Name())
	if err != nil || !found {
		return false, err
	}
	if published, err := paths.StagingRootForMode(pipeline.ProjectRoot, pipeline.Mode.Name()); err != nil || published != root {
		return false, err
	}
	workspace := pipeline.WorkspaceRoot
	if workspace == "" {
		workspace = pipeline.ProjectRoot
	}
	in, err := readInputs(pipeline.ProjectRoot, workspace, pipeline.Mode, nil, lockDigest)
	if err != nil {
		return false, err
	}
	current, err := in.materialized(workspace, nil)
	if err != nil || stored != in.synced(current) {
		return false, err
	}
	// A user install that now hides a staged item makes staging stale.
	return pipeline.Verify() == nil, nil
}

// tidyTempDirectories removes what deleted projects left in the temp directory
// and, after a publish of modeName, the generations nothing uses any more.
// Its cost is what those directories hold, so a launch never waits for it and
// other commands wait briefly; an early exit leaves the rest for a later run.
func tidyTempDirectories(projectRoot string, launch bool, modeName string) {
	tidied := make(chan struct{})
	go func() {
		if modeName != "" {
			harnesses := registry.All()
			paths.ReclaimStagingGenerations(projectRoot, modeName, func(root string) bool {
				if slices.Contains(recordedGenerations(projectRoot, modeName), root) {
					return false
				}
				return !slices.ContainsFunc(harnesses, func(candidate registry.Entry) bool {
					return candidate.RetireGenerationHome != nil && !candidate.RetireGenerationHome(projectRoot, modeName, root)
				})
			})
		}
		removeOrphans(projectRoot, launch)
		close(tidied)
	}()
	if !launch {
		select {
		case <-tidied:
		case <-time.After(tidyWait):
		}
	}
}
