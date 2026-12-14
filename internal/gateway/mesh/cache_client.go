package mesh

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
)

// RequestStream streams the local gateway response with its HTTP route timeout.
type RequestStream func(ctx context.Context, home, method, path string, dst io.Writer, maxBytes int64) error

// WithPeerCache adds an optional download source; it opens nothing on a cached launch.
func WithPeerCache(ctx context.Context, home string, library *registry.Store, request RequestStream) context.Context {
	ctx = cache.WithPeerRestore(ctx, func(ctx context.Context, pkg lockfile.Package, destination string) error {
		localHome := home
		if localHome == "" {
			var err error
			localHome, err = paths.UserAgentpackHome()
			if err != nil {
				return err
			}
		}
		return FetchCache(ctx, localHome, pkg, destination, request)
	})
	if library != nil {
		return cache.WithLibrarySource(ctx, library.LookupSavedPackage, library.FillSavedPackage)
	}
	open := func() (*registry.Store, error) {
		localHome := home
		if localHome == "" {
			var err error
			localHome, err = paths.UserAgentpackHome()
			if err != nil {
				return nil, err
			}
		}
		return registry.New(localHome)
	}
	return cache.WithLibrarySource(ctx, func(id, commit string, live bool) (lockfile.Package, error) {
		store, err := open()
		if err != nil {
			return lockfile.Package{}, err
		}
		defer store.Close()
		return store.LookupSavedPackage(id, commit, live)
	}, func(pkg lockfile.Package, destination string) error {
		store, err := open()
		if err != nil {
			return err
		}
		defer store.Close()
		return store.FillSavedPackage(pkg, destination)
	})
}

func FetchCache(ctx context.Context, home string, pkg lockfile.Package, destination string, request RequestStream) error {
	if !cache.ValidKey(pkg.CacheKey) || !lockfile.ValidContentHash(pkg.ContentHash) {
		return errors.New("peer fetch requires a verified cache key")
	}
	file, err := os.CreateTemp(filepath.Dir(destination), ".peer-cache-*.tar")
	if err != nil {
		return err
	}
	defer func() { file.Close(); os.Remove(file.Name()) }()
	path := "/api/cache/" + pkg.CacheKey + "?hash=" + url.QueryEscape(pkg.ContentHash)
	if err := request(ctx, home, http.MethodGet, path, file, cache.MaxPeerTarBytes); err != nil {
		return err
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	return cache.ExtractPeerTar(file, destination)
}
