package cache

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// CopyPackageDirToCache installs the source files of a local directory (see
// SourceFiles: no links, ignored files left out). The cache key and commit
// derive from those files, so an unchanged directory keeps its entry as it is.
func CopyPackageDirToCache(source, identityPrefix string) (cacheKey, commit, destination, digest string, err error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return "", "", "", "", err
	}
	temporary, digest, err := stage(lockfile.Package{URL: FileURL(source)}, func(directory string) (err error) {
		commit, err = hashAndCopySourceTree(source, directory)
		return err
	})
	if err != nil {
		return "", "", "", "", err
	}
	defer os.RemoveAll(temporary)
	cacheKey = ComputeKey(identityPrefix + "\x00" + commit)
	if destination, err = EntryDir(cacheKey); err != nil {
		return "", "", "", "", err
	}
	if _, err := swap(temporary, destination, digest); err != nil {
		return "", "", "", "", err
	}
	return cacheKey, commit, destination, digest, nil
}

func copyFile(source, destination string) error {
	input, err := os.Open(source)
	if err != nil {
		return fmt.Errorf("open copy source %s: %w", source, err)
	}
	defer input.Close()
	info, err := input.Stat()
	if err != nil {
		return fmt.Errorf("inspect copy source %s: %w", source, err)
	}
	bits, err := paths.PackageExecuteBits(source, info.Mode())
	if err != nil {
		return err
	}
	return copyReader(input, destination, bits)
}

// copyReader writes destination 0644, keeping the execute bits of mode.
func copyReader(input io.Reader, destination string, mode fs.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(destination), 0o755); err != nil {
		return fmt.Errorf("create copy parent %s: %w", filepath.Dir(destination), err)
	}
	permissions := 0o644 | mode.Perm()&0o111
	output, err := os.OpenFile(destination, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, permissions)
	if err != nil {
		return fmt.Errorf("create copy destination %s: %w", destination, err)
	}
	_, copyErr := io.Copy(output, input)
	if err := errors.Join(copyErr, output.Close(), paths.PackageFileMode(destination, permissions)); err != nil {
		return fmt.Errorf("copy to %s: %w", destination, err)
	}
	return nil
}
