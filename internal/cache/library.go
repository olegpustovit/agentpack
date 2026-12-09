package cache

import (
	"context"
	"fmt"
	"strings"

	"github.com/olegpustovit/agentpack/internal/lockfile"
)

const LibraryModulePrefix = "library/"
const LibraryURLPrefix = "agentpack-library:"

func LibraryID(module string) (string, bool) {
	id, ok := strings.CutPrefix(module, LibraryModulePrefix)
	return id, ok && len(id) == 32 && IsLibraryHex(id)
}

func IsLibraryCommit(commit string) bool { return len(commit) == 64 && IsLibraryHex(commit) }

func IsLibraryHex(value string) bool {
	return strings.IndexFunc(value, func(r rune) bool { return !(r >= '0' && r <= '9' || r >= 'a' && r <= 'f') }) < 0
}

func LibraryPackage(id, commit, name, digest string) lockfile.Package {
	url := LibraryURLPrefix + id + "@" + commit
	return lockfile.Package{Module: LibraryModulePrefix + id, Kind: lockfile.PackagePlugin, Commit: commit, Owner: "library", Repo: id, URL: url, CacheKey: ComputeKey(url), Name: name, ContentHash: digest}
}

func checkLibraryEntry(pkg lockfile.Package) error {
	id, ok := LibraryID(pkg.Module)
	expected := LibraryPackage(id, pkg.Commit, pkg.Name, pkg.ContentHash)
	expected.Direct = pkg.Direct
	if !ok || !IsLibraryCommit(pkg.Commit) || !strings.HasPrefix(pkg.ContentHash, lockfile.ContentHashPrefix) || !lockfile.ValidContentHash(pkg.ContentHash) || expected != pkg {
		return fmt.Errorf("invalid Library pin in pack.lock; restore the lock from version control")
	}
	return nil
}

type librarySource struct {
	lookup func(id, commit string, live bool) (lockfile.Package, error)
	fill   RemoteRestoreFunc
}
type librarySourceKey struct{}

func WithLibrarySource(ctx context.Context, lookup func(id, commit string, live bool) (lockfile.Package, error), fill RemoteRestoreFunc) context.Context {
	return context.WithValue(ctx, librarySourceKey{}, librarySource{lookup: lookup, fill: fill})
}

func LookupLibrary(ctx context.Context, id, commit string, live bool) (lockfile.Package, error) {
	source, ok := ctx.Value(librarySourceKey{}).(librarySource)
	if !ok {
		return lockfile.Package{}, fmt.Errorf("Library package unavailable; use a gateway with a replicated Library")
	}
	pkg, err := source.lookup(id, commit, live)
	if err == nil {
		err = checkLibraryEntry(pkg)
	}
	return pkg, err
}

func restoreLibrary(ctx context.Context, pkg lockfile.Package, destination string) error {
	if err := checkLibraryEntry(pkg); err != nil {
		return err
	}
	source, ok := ctx.Value(librarySourceKey{}).(librarySource)
	if !ok {
		return fmt.Errorf("Library package unavailable; use a gateway with a replicated Library")
	}
	return source.fill(pkg, destination)
}
