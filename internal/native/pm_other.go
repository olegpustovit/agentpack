//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

import (
	"context"
	"errors"

	"github.com/olegpustovit/agentpack/internal/lockfile"
)

func UpgradePM(context.Context, string) error {
	return errors.New("native package manager releases are unavailable for this platform")
}

func TreeDigest(string) (string, error) { return "", nil }

func CheckLockEntries(lockfile.PackLock) bool { return false }

func VerifyPackage(string, string) (bool, bool) { return false, false }

func StageFiles(string) ([]string, bool) { return nil, false }

func ArchiveLink(string, string) (bool, bool) { return false, false }

func ResolveWave(string) ([]string, bool) { return nil, false }
