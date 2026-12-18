package cache

import (
	"context"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path"
	"strings"

	githubsource "github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

func BlobParentPrefixes(blobPath string) []string {
	current := path.Dir(strings.Trim(blobPath, "/"))
	var prefixes []string
	for current != "." && current != "/" {
		prefixes = append(prefixes, current)
		current = path.Dir(current)
	}
	return append(prefixes, "")
}

func githubCacheKey(source githubsource.Source, commit string) (string, error) {
	if key, ok := native.GitHubPackageCacheKey(source.Owner, source.Repo, source.Path, commit); ok {
		return key, nil
	}
	return "", fmt.Errorf("compute GitHub cache key for %s/%s: libap_pm is required", source.Owner, source.Repo)
}

func MaterializeGitHubTree(ctx context.Context, client *http.Client, source githubsource.Source, displayURL string, forceRefresh bool) (lockfile.Package, error) {
	if _, err := paths.EnsureUserAgentpackLayout(); err != nil {
		return lockfile.Package{}, err
	}
	commit, err := githubsource.ResolveRef(ctx, client, source.Owner, source.Repo, source.GitRef, forceRefresh)
	if err != nil {
		return lockfile.Package{}, err
	}
	effective := source
	archive, release := "", func() {}
	defer func() { release() }()
	if strings.Contains(displayURL, "/blob/") && githubsource.PathLooksLikeFile(source.Path) {
		for _, prefix := range BlobParentPrefixes(source.Path) {
			candidate := source
			candidate.Path = prefix
			key, err := githubCacheKey(candidate, commit)
			if err != nil {
				return lockfile.Package{}, err
			}
			out, entryErr := EntryDir(key)
			if entryErr == nil && IsPackageRoot(out) {
				effective.Path = prefix
				break
			}
		}
		if effective.Path == source.Path {
			if archive, release, err = githubsource.DownloadTarball(ctx, client, source.Owner, source.Repo, commit); err != nil {
				return lockfile.Package{}, err
			}
			if err := readArchive(archive, func(reader io.Reader) (err error) {
				effective.Path, err = archivePackagePrefix(reader, source.Path)
				return err
			}); err != nil {
				return lockfile.Package{}, err
			}
		}
	} else {
		effective.Path = strings.Trim(source.Path, "/")
	}
	cacheKey, err := githubCacheKey(effective, commit)
	if err != nil {
		return lockfile.Package{}, err
	}
	out, err := EntryDir(cacheKey)
	if err != nil {
		return lockfile.Package{}, err
	}
	displayURL = githubsource.CanonicalTreeURL(effective)
	digest := ""
	if !IsPackageRoot(out) {
		fill := func(directory string) error {
			if archive == "" {
				if archive, release, err = githubsource.DownloadTarball(ctx, client, source.Owner, source.Repo, commit); err != nil {
					return err
				}
			}
			if err := extractArchive(archive, effective.Path, directory); err != nil {
				return fmt.Errorf("%w in %s/%s archive at %.8s", err, effective.Owner, effective.Repo, commit)
			}
			if !IsPackageRoot(directory) {
				// Not a package by itself: the repository's catalog entry may define it.
				return readArchive(archive, func(reader io.Reader) error {
					_, err := writeCatalogManifest(reader, effective, directory)
					return err
				})
			}
			return nil
		}
		if digest, _, err = Install(lockfile.Package{URL: displayURL, CacheKey: cacheKey}, fill); err != nil {
			return lockfile.Package{}, err
		}
	}
	pkg, err := ClassifyMaterialized(out, displayURL, effective, commit, cacheKey)
	// Only bytes downloaded by this call may set the hash; an entry that was
	// already cached is left for the resolver to verify against the lock.
	pkg.ContentHash = digest
	return pkg, err
}

func GitHubRestore(ctx context.Context, client *http.Client) RemoteRestoreFunc {
	return func(pkg lockfile.Package, destination string) error {
		if strings.HasPrefix(pkg.Module, LibraryModulePrefix) || strings.HasPrefix(pkg.URL, LibraryURLPrefix) {
			return restoreLibrary(ctx, pkg, destination)
		}
		if peer, ok := ctx.Value(peerRestoreKey{}).(func(context.Context, lockfile.Package, string) error); ok && pkg.ContentHash != "" {
			if err := peer(ctx, pkg, destination); err == nil {
				if actual, err := TreeDigest(destination); err == nil && actual == pkg.ContentHash {
					return nil
				}
			}
		}
		archive, release, err := githubsource.DownloadTarball(ctx, client, pkg.Owner, pkg.Repo, pkg.Commit)
		if err != nil {
			return err
		}
		defer release()
		// Whatever a peer left is not part of the archive.
		if err := errors.Join(os.RemoveAll(destination), os.Mkdir(destination, 0o755)); err != nil {
			return err
		}
		if err := extractArchive(archive, pkg.Path, destination); err != nil {
			return err
		}
		if !IsPackageRoot(destination) {
			source := githubsource.Source{Owner: pkg.Owner, Repo: pkg.Repo, GitRef: pkg.Commit, Path: pkg.Path}
			return readArchive(archive, func(reader io.Reader) error {
				_, err := writeCatalogManifest(reader, source, destination)
				return err
			})
		}
		return nil
	}
}

// readArchive hands a spooled archive to read, which consumes it once.
func readArchive(archive string, read func(io.Reader) error) error {
	file, err := os.Open(archive)
	if err != nil {
		return err
	}
	defer file.Close()
	return read(file)
}

// extractArchive unpacks the repository path of a spooled archive into destination.
func extractArchive(archive, path, destination string) error {
	return readArchive(archive, func(reader io.Reader) error {
		written, err := githubsource.ExtractTarballWithPrefix(reader, path, destination)
		if err == nil && written == 0 && path != "" {
			err = fmt.Errorf("no files matched repository path %q", path)
		}
		return err
	})
}

func archivePackagePrefix(reader io.Reader, blobPath string) (string, error) {
	prefixes := BlobParentPrefixes(blobPath)
	directories := make([]string, len(prefixes))
	for i, prefix := range prefixes {
		directories[i] = strings.Trim(strings.ReplaceAll(prefix, "\\", "/"), "/")
	}
	best := len(prefixes)
	var batch [256]string
	used, size := 0, 0
	var inventoryErr error
	flush := func() {
		if used == 0 {
			return
		}
		if index, checked := native.ArchivePackageRoot(directories[:best], batch[:used]); checked {
			best = index
		} else {
			inventoryErr = fmt.Errorf("select archive package root for %s: libap_pm rejected the paths", blobPath)
		}
		clear(batch[:used])
		used, size = 0, 0
	}
	if err := githubsource.ScanRepoRelativePaths(reader, func(name string) {
		if best != 0 && inventoryErr == nil {
			batch[used] = name
			used++
			size += len(name) + 1
			if used == len(batch) || size >= 32*1024 {
				flush()
			}
		}
	}); err != nil {
		return "", err
	}
	flush()
	if inventoryErr != nil {
		return "", inventoryErr
	}
	if best < len(prefixes) {
		return prefixes[best], nil
	}
	return githubsource.ParentDirInRepo(blobPath), nil
}
