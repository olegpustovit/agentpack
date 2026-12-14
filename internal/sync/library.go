package sync

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/staging"
)

var ErrLibraryConflict = errors.New("Library package conflicts with an existing artifact")

func checkLibraryInstall(definition, workspace string, pkg lockfile.Package) error {
	incumbent, err := loadLockOrEmpty(definition)
	if err != nil {
		return err
	}
	ids, err := staging.PackageArtifactIDs(pkg)
	if err != nil {
		return err
	}
	wanted := make(map[string]bool, len(ids))
	for _, id := range ids {
		wanted[strings.ToUpper(id)] = true
	}
	local, err := staging.DiscoverProjectArtifacts(workspace)
	if err != nil {
		return err
	}
	for _, item := range local {
		if wanted[strings.ToUpper(item.ID)] {
			return fmt.Errorf("%w: %s is already present in the checkout", ErrLibraryConflict, item.ID)
		}
	}
	for _, other := range incumbent.lock.Packages {
		if other.Module == pkg.Module {
			continue
		}
		if !strings.HasPrefix(other.ContentHash, lockfile.ContentHashPrefix) {
			return fmt.Errorf("%w: verify the existing packages with agentpack lock", ErrLibraryConflict)
		}
		if err := cache.VerifyPackage(other); err != nil {
			return err
		}
		ids, err := staging.PackageArtifactIDs(other)
		if err != nil {
			return err
		}
		for _, id := range ids {
			if wanted[strings.ToUpper(id)] {
				return fmt.Errorf("%w: %s is already provided by %s", ErrLibraryConflict, id, other.Module)
			}
		}
	}
	return nil
}

type reviewedStage struct {
	publish func() error
	cleanup func()
}

type reviewedSync struct {
	manifest *manifest.Manifest
	verify   func(staging.Pipeline) error
	stages   []reviewedStage
}

// SyncReviewed verifies all candidate generations before publishing the
// definition or any generation pointer. The caller journals the file mutation.
func (service Service) SyncReviewed(ctx context.Context, root string, modes []string, manifestBytes, lockBytes []byte, verify func(staging.Pipeline) error, commitDefinition func() error) error {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return err
	}
	held, release, err := LockDefinition(ctx, root)
	if err != nil {
		return err
	}
	defer release()
	project, err := manifest.Parse(manifestBytes)
	if err != nil {
		return err
	}
	file, err := parseLockFile(root, lockBytes, cache.CheckLockEntries)
	if err != nil {
		return err
	}
	reviewed := reviewedSync{manifest: project, verify: verify}
	defer func() {
		for i := len(reviewed.stages) - 1; i >= 0; i-- {
			reviewed.stages[i].cleanup()
		}
	}()
	for _, name := range modes {
		options := SyncOptions{Frozen: true, Mode: name, WorkspaceRoot: service.WorkspaceRoot, reviewed: &reviewed}
		if _, _, err := service.sync(held, root, options, file, nil); err != nil {
			return err
		}
	}
	if err := commitDefinition(); err != nil {
		return err
	}
	for _, stage := range reviewed.stages {
		if err := stage.publish(); err != nil {
			return err
		}
	}
	return nil
}
