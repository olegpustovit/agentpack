package paths

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"

	"golang.org/x/sys/windows"
)

const executableStream = ":agentpack-executable:$DATA"

// PackageFileMode records archive permissions Windows cannot express in chmod.
func PackageFileMode(path string, mode fs.FileMode) error {
	if err := os.Chmod(path, mode); err != nil {
		return err
	}
	stream := path + executableStream
	if mode&0o111 != 0 {
		return os.WriteFile(stream, []byte("x"), 0o600)
	}
	err := os.Remove(stream)
	if executableStreamAbsent(err) {
		return nil
	}
	return err
}

// PackageExecuteBits preserves the portable execute flag for staged copies.
func PackageExecuteBits(path string, mode fs.FileMode) (fs.FileMode, error) {
	executable, err := PackageExecutable(path, mode)
	if executable {
		return 0o111, err
	}
	return 0, err
}

// PackageExecutable reads the per-file executable record without hashing it as a file.
func PackageExecutable(path string, _ fs.FileMode) (bool, error) {
	stream, err := os.Open(path + executableStream)
	if executableStreamAbsent(err) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	defer stream.Close()
	value, err := io.ReadAll(io.LimitReader(stream, 2))
	if err != nil {
		return false, err
	}
	if string(value) != "x" {
		return false, fmt.Errorf("invalid package executable record for %s", path)
	}
	return true, nil
}

func executableStreamAbsent(err error) bool {
	return errors.Is(err, fs.ErrNotExist) || errors.Is(err, windows.ERROR_INVALID_NAME) || errors.Is(err, windows.ERROR_NOT_SUPPORTED)
}
