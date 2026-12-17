package sync

import (
	"context"
	"errors"
	"fmt"
	"path/filepath"
	"time"

	"github.com/gofrs/flock"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/paths"
	library "github.com/olegpustovit/agentpack/internal/registry"
)

// mutationHeld marks a context whose caller holds the mutation lock at path.
type mutationHeld struct{ path string }

// LockDefinition holds root's definition mutation lock, which serializes every
// writer of agentpack.toml and pack.lock and every rebuild, until release.
// Commands hold it through restart; launches release it after preparation,
// before running the agent. The returned context carries the hold, so a Sync
// called with it does not wait on its own caller; any other caller, in this
// process or another, waits. It also finishes an interrupted Library restore.
func LockDefinition(ctx context.Context, root string) (held context.Context, release func() error, err error) {
	return lockDefinition(ctx, root, false)
}

// LockArtifactDefinition permits the artifact transaction owner to recover its journal.
func LockArtifactDefinition(ctx context.Context, root string) (context.Context, func() error, error) {
	return lockDefinition(ctx, root, true)
}

func lockDefinition(ctx context.Context, root string, artifactRecovery bool) (held context.Context, release func() error, err error) {
	path, err := paths.ProjectStateFile(root, "mutation.lock")
	if err != nil {
		return ctx, nil, err
	}
	key := mutationHeld{path}
	if ctx.Value(key) != nil {
		return ctx, func() error { return nil }, nil
	}
	if err := paths.EnsurePrivateDirectory(filepath.Dir(path)); err != nil {
		return ctx, nil, err
	}
	// flock excludes other descriptors in this process too, so two goroutines serialize.
	lock := flock.New(path)
	acquired, err := lock.TryLockContext(ctx, 50*time.Millisecond)
	if err == nil && !acquired {
		err = ctx.Err()
	}
	if err != nil {
		_ = lock.Close()
		return ctx, nil, fmt.Errorf("wait for project mutation: %w", err)
	}
	home, err := paths.UserAgentpackHome()
	if err == nil {
		err = library.RecoverDefinition(home, root)
		if artifactRecovery && errors.Is(err, library.ErrArtifactMovePending) {
			err = nil
		}
	}
	if err != nil {
		_ = lock.Close()
		return ctx, nil, fmt.Errorf("recover interrupted library restore: %w", err)
	}
	if err := paths.RecoverStagingPublication(filepath.Dir(path)); err != nil {
		_ = lock.Close()
		return ctx, nil, fmt.Errorf("recover interrupted staging publication: %w", err)
	}
	return context.WithValue(ctx, key, true), lock.Unlock, nil
}

// InitializeMissingDefinition creates the project files that are absent. The caller
// holds the definition lock when initializing a shared root.
func InitializeMissingDefinition(root, name, version string) error {
	if !paths.IsRegularFile(paths.ManifestPath(root)) {
		if err := manifest.WriteStub(root, name, version); err != nil {
			return err
		}
	}
	if !paths.IsRegularFile(paths.LockPath(root)) {
		if err := lockfile.Init(root, name, version); err != nil {
			return err
		}
	}
	return nil
}
