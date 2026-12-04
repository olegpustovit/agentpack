//go:build !windows

package lockfile

import (
	"os"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func readLockFile(path string) ([]byte, error) {
	return os.ReadFile(path)
}

func writeLockFile(path string, data []byte) error {
	return paths.WriteAtomic(path, data, 0o644)
}
