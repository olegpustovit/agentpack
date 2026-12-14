//go:build windows

package paths

import (
	"errors"
	"os"
	"time"

	"golang.org/x/sys/windows"
)

const metadataReadFlags = os.O_RDONLY

func RenameDurable(source, target string, replace bool) error {
	from, err := windows.UTF16PtrFromString(source)
	if err != nil {
		return err
	}
	to, err := windows.UTF16PtrFromString(target)
	if err != nil {
		return err
	}
	flags := uint32(windows.MOVEFILE_WRITE_THROUGH)
	if replace {
		flags |= windows.MOVEFILE_REPLACE_EXISTING
	}
	return retryAtomicRename(func() error { return windows.MoveFileEx(from, to, flags) })
}

func replaceAtomic(source, target string) error {
	return retryAtomicRename(func() error { return os.Rename(source, target) })
}

func retryAtomicRename(rename func() error) error {
	deadline := time.Now().Add(500 * time.Millisecond)
	for {
		err := rename()
		// Concurrent replacements or open readers can briefly deny a rename.
		if !(errors.Is(err, windows.ERROR_ACCESS_DENIED) || errors.Is(err, windows.ERROR_SHARING_VIOLATION)) || !time.Now().Before(deadline) {
			return err
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func replaceAtomic(source, target string) error {
	deadline := time.Now().Add(500 * time.Millisecond)
	for {
		err := os.Rename(source, target)
		// Concurrent replacements or open readers can briefly deny a rename.
		if !(errors.Is(err, windows.ERROR_ACCESS_DENIED) || errors.Is(err, windows.ERROR_SHARING_VIOLATION)) || !time.Now().Before(deadline) {
			return err
		}
		time.Sleep(10 * time.Millisecond)
	}
}
