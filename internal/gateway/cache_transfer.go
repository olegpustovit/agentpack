package gateway

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
)

// WithPeerCache adds an optional download source; it opens nothing on a cached launch.
func WithPeerCache(ctx context.Context, home string) context.Context {
	ctx = cache.WithPeerRestore(ctx, func(ctx context.Context, pkg lockfile.Package, destination string) error {
		localHome := home
		if localHome == "" {
			var err error
			localHome, err = paths.UserAgentpackHome()
			if err != nil {
				return err
			}
		}
		return FetchCache(ctx, localHome, pkg, destination)
	})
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

func FetchCache(ctx context.Context, home string, pkg lockfile.Package, destination string) error {
	if !cache.ValidKey(pkg.CacheKey) || !lockfile.ValidContentHash(pkg.ContentHash) {
		return errors.New("peer fetch requires a verified cache key")
	}
	file, err := os.CreateTemp(filepath.Dir(destination), ".peer-cache-*.tar")
	if err != nil {
		return err
	}
	defer func() { file.Close(); os.Remove(file.Name()) }()
	path := "/api/cache/" + pkg.CacheKey + "?hash=" + url.QueryEscape(pkg.ContentHash)
	if err := NodeRequestStream(ctx, home, http.MethodGet, path, file, cache.MaxPeerTarBytes); err != nil {
		return err
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	return cache.ExtractPeerTar(file, destination)
}

func (g *Gateway) registerCacheTransfer(mux routeRegistrar) {
	mux.HandleFunc("GET /api/cache/{cache_key}", g.serveCache)
}

func (g *Gateway) serveCache(w http.ResponseWriter, r *http.Request) {
	g.cacheTransfer().Serve(w, r, g.tailnetTarget)
}

func (g *Gateway) cacheTransfer() mesh.CacheTransfer {
	return mesh.CacheTransfer{
		Home: g.options.Home, Store: g.store, Library: g.options.Library.Store,
		PeerID:    func(ctx context.Context) string { id, _ := ctx.Value(replicaPeerKey{}).(string); return id },
		Enrolled:  func(id string) bool { return g.peer(id).Mesh },
		ReadError: meshReadError,
	}
}
