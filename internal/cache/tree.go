package cache

import (
	"os"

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
