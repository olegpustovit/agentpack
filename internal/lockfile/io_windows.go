package lockfile

import (
	"errors"
	"os"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
	"golang.org/x/sys/windows"
)

const lockIORetryBudget = 500 * time.Millisecond

func readLockFile(path string) ([]byte, error) {
	deadline := time.Now().Add(lockIORetryBudget)
	for {
		data, err := os.ReadFile(path)
		if !retryLockIO(err, deadline) {
			return data, err
		}
	}
}

func writeLockFile(path string, data []byte) error {
	deadline := time.Now().Add(lockIORetryBudget)
	for {
		err := paths.WriteAtomic(path, data, 0o644)
		if !retryLockIO(err, deadline) {
			return err
		}
	}
}

func retryLockIO(err error, deadline time.Time) bool {
	if err == nil || !time.Now().Before(deadline) {
		return false
	}
	// An open reader can make the Windows replacement report access denied.
	var renameErr *os.LinkError
	if !errors.Is(err, windows.ERROR_SHARING_VIOLATION) &&
		!(errors.As(err, &renameErr) && errors.Is(renameErr, windows.ERROR_ACCESS_DENIED)) {
		return false
	}
	time.Sleep(10 * time.Millisecond)
	return true
}
