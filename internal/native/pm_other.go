//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

import (
	"context"
	"errors"
	"iter"

	"github.com/olegpustovit/agentpack/internal/lockfile"
)

func UpgradeLibrary(context.Context, string, string) error {
	return errors.New("native library releases are unavailable for this platform")
}

func TreeDigest(string) (string, error) { return "", nil }

func CheckLockEntries(lockfile.PackLock) bool { return false }

func VerifyPackage(string, string) (bool, bool) { return false, false }

func StageFiles(string) ([]string, bool) { return nil, false }

func ArchiveLink(string, string) (bool, bool) { return false, false }

func ResolveWave(string) ([]string, bool) { return nil, false }

func ResolveEdge(byte, string, string) (ResolveEdgeAction, bool) { return 0, false }

func ArchiveEntry(byte, string, string) (ArchiveAction, bool) { return 0, false }

func ClassifyStageFiles(iter.Seq[string], string) ([]StageFileClass, bool) { return nil, false }

func StageSnapshot(string) (string, []string, bool) { return "", nil, false }
