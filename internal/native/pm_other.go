//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

import (
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"iter"
)

func TreeDigest(string) (string, error) { return "", nil }

func CheckLockEntries(lockfile.PackLock) bool { return false }

func VerifyPackage(string, string) (bool, bool) { return false, false }

func StageFiles(string) ([]string, bool) { return nil, false }

func ArchiveLink(string, string) (bool, bool) { return false, false }

func ResolveWave(string) ([]string, bool) { return nil, false }

func ResolveEdge(byte, string, string) (ResolveEdgeAction, bool) { return 0, false }

func ArchiveEntry(byte, string, string) (ArchiveAction, bool) { return 0, false }

func ClassifyStageFiles(iter.Seq[string], string) ([]StageFileClass, bool) { return nil, false }
