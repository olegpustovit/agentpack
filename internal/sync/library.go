package sync

import (
	"errors"
	"fmt"
	"strings"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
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
