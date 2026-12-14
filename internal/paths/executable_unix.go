//go:build !windows

package paths

import (
	"io/fs"
	"os"
)

func PackageFileMode(path string, mode fs.FileMode) error { return os.Chmod(path, mode) }

func PackageExecutable(_ string, mode fs.FileMode) (bool, error) { return mode&0o111 != 0, nil }

func PackageExecuteBits(_ string, mode fs.FileMode) (fs.FileMode, error) { return mode & 0o111, nil }
