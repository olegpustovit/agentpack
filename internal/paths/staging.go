package paths

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"sync"

	"github.com/gofrs/flock"
)

const stagedRecordName = ".staged.json"

// A command keeps its staging selection and shared leases through child
// exit and credential recovery, even after another process publishes.
var stagingSelections, stagingLeases sync.Map

func retainStagingLease(root string, lease *flock.Flock) {
	if lease != nil {
		if _, loaded := stagingLeases.LoadOrStore(root, lease); loaded {
			_ = lease.Unlock()
		}
	}
}

// ReleaseStagingSelections drops the process's selections and leases below
// directory. Call it when all in-process users of that directory have stopped.
func ReleaseStagingSelections(directory string) error {
	base, err := filepath.Abs(directory)
	if err != nil {
		return err
	}
	within := func(path string) bool {
		relative, err := filepath.Rel(base, path)
		return err == nil && filepath.IsLocal(relative)
	}
	stagingSelections.Range(func(key, _ any) bool {
		if within(key.(string)) {
			stagingSelections.Delete(key)
		}
		return true
	})
	stagingLeases.Range(func(key, _ any) bool {
		if within(key.(string)) {
			if lease, ok := stagingLeases.LoadAndDelete(key); ok {
				err = errors.Join(err, lease.(*flock.Flock).Unlock())
			}
		}
		return true
	})
	return err
}

func stagingModePath(projectRoot, modeName string, create bool) (string, error) {
	root, err := stagingRootBase(projectRoot)
	if err != nil {
		return "", err
	}
	if create {
		err = EnsureOwnedPrivateDirectory(root)
	} else {
		err = checkStagingRoot(root)
	}
	if err != nil {
		return "", err
	}
	return filepath.Abs(filepath.Join(root, "modes", ModePathComponent(modeName)))
}

// EnsureOwnedPrivateDirectory refuses an unsafe existing directory before using it.
func EnsureOwnedPrivateDirectory(root string) error {
	err := checkStagingRoot(root)
	if !os.IsNotExist(err) {
		return err
	}
	return createOwnedPrivateDirectory(root)
}

func checkStagingRoot(root string) error {
	info, err := os.Lstat(root)
	if err != nil {
		return err
	}
	if !info.IsDir() {
		return fmt.Errorf("staging root must be a directory: %s", root)
	}
	return checkStagingOwnership(root, info)
}

func stagingGenerations(legacy string) GenerationSet {
	return GenerationSet{
		Directory: filepath.Dir(legacy),
		Prefix:    filepath.Base(legacy) + "-g-",
		Pointer:   legacy + ".current",
	}
}

func projectStagingGenerations(project, legacy string) (GenerationSet, error) {
	set := stagingGenerations(legacy)
	if runtime.GOOS != "linux" || filepath.Base(legacy) != "default" {
		return set, nil
	}
	var err error
	set.journal, err = ProjectStateFile(project, stagingPublicationName)
	return set, err
}

// LeaseStagingRoot borrows a generation without changing the process's launch selection.
// With no recorded root it borrows the current publication.
func LeaseStagingRoot(projectRoot, modeName, recorded string) (string, func() error, error) {
	modePath, err := stagingModePath(projectRoot, modeName, false)
	if errors.Is(err, os.ErrNotExist) {
		return "", nil, nil
	}
	if err != nil {
		return "", nil, err
	}
	set, err := projectStagingGenerations(projectRoot, modePath)
	if err != nil {
		return "", nil, err
	}
	if recorded != "" {
		lease, err := set.Lease(recorded)
		if lease == nil || err != nil {
			return "", nil, err
		}
		return recorded, lease.Unlock, nil
	}
	root, lease, err := set.LeaseCurrent()
	if lease == nil || err != nil {
		return "", nil, err
	}
	return root, lease.Unlock, nil
}

func StagingRootForMode(projectRoot, modeName string) (string, error) {
	legacy, err := stagingModePath(projectRoot, modeName, true)
	if err != nil {
		return "", err
	}
	return selectStagingRoot(projectRoot, legacy)
}

func selectStagingRoot(projectRoot, legacy string) (string, error) {
	if selected, ok := stagingSelections.Load(legacy); ok {
		return selected.(string), nil
	}
	set, err := projectStagingGenerations(projectRoot, legacy)
	if err != nil {
		return "", err
	}
	root, lease, err := set.LeaseCurrent()
	if err != nil {
		return "", err
	}
	if root == "" {
		root = legacy
	}
	retainStagingLease(root, lease)
	selected, _ := stagingSelections.LoadOrStore(legacy, root)
	return selected.(string), nil
}

// StagingGenerationName identifies the selected generation for durable
// companions that share its lease. Legacy mode directories have no suffix.
func StagingGenerationName(projectRoot, modeName string) (string, error) {
	legacy, err := stagingModePath(projectRoot, modeName, true)
	if err != nil {
		return "", err
	}
	root, err := selectStagingRoot(projectRoot, legacy)
	if err != nil || root == legacy {
		return "", err
	}
	return filepath.Base(root), nil
}

// SelectStagingGeneration makes this command reuse a remembered root if it
// can still be leased. A retired or unrelated root is ignored.
func SelectStagingGeneration(projectRoot, modeName, root string) error {
	legacy, err := stagingModePath(projectRoot, modeName, true)
	if err != nil {
		return err
	}
	if already, ok := stagingSelections.Load(legacy); ok && already == root {
		return nil
	}
	set, err := projectStagingGenerations(projectRoot, legacy)
	if err != nil {
		return err
	}
	lease, err := set.Lease(root)
	if err != nil || lease == nil {
		return err
	}
	retainStagingLease(root, lease)
	stagingSelections.Store(legacy, root)
	return nil
}

// StagingGeneration holds the prior process selection for rollback.
type StagingGeneration struct {
	*Generation
	previous, legacy string
}

func BeginStagingGeneration(projectRoot, modeName string) (*StagingGeneration, error) {
	legacy, err := stagingModePath(projectRoot, modeName, true)
	if err != nil {
		return nil, err
	}
	previous, err := selectStagingRoot(projectRoot, legacy)
	if err != nil {
		return nil, err
	}
	set, err := projectStagingGenerations(projectRoot, legacy)
	if err != nil {
		return nil, err
	}
	generation, err := set.Begin()
	if err != nil {
		return nil, err
	}
	stagingSelections.Store(legacy, generation.root)
	return &StagingGeneration{Generation: generation, previous: previous, legacy: legacy}, nil
}

func (generation *StagingGeneration) Commit() error {
	if err := generation.Generation.Commit(); err != nil {
		return err
	}
	retainStagingLease(generation.root, generation.lease)
	return nil
}

func (generation *StagingGeneration) Abort() {
	if !generation.published {
		stagingSelections.CompareAndSwap(generation.legacy, generation.root, generation.previous)
		// Keep the failed tree for recovery even if verification already wrote a record.
		if err := os.Remove(filepath.Join(generation.root, stagedRecordName)); err != nil && !os.IsNotExist(err) {
			retainStagingLease(generation.root, generation.lease)
			return
		}
		stagingLeases.CompareAndDelete(generation.root, generation.lease)
		_ = generation.lease.Unlock()
	}
}

// ReclaimStagingGenerations considers only fully built, unleased trees that
// are no longer current. Reclaiming is best effort.
func ReclaimStagingGenerations(projectRoot, modeName string, canRetire func(string) bool) {
	legacy, err := stagingModePath(projectRoot, modeName, false)
	if err != nil {
		return
	}
	set, err := projectStagingGenerations(projectRoot, legacy)
	if err != nil {
		return
	}
	set.Reclaim(func(root string) bool {
		_, err := os.Lstat(filepath.Join(root, stagedRecordName))
		return err == nil && (canRetire == nil || canRetire(root))
	})
}
