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
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const cacheRoutePrefix = "/api/cache/"

const CacheRoute = "GET " + cacheRoutePrefix + "{cache_key}"

// CachePath returns the canonical transfer path for a valid cache key.
func CachePath(key string) (string, bool) {
	if !cache.ValidKey(key) {
		return "", false
	}
	return cacheRoutePrefix + key, true
}

// CacheTransfer serves verified packages over local and enrolled mesh transports.
type CacheTransfer struct {
	Home      string
	Store     *state.Store
	Library   *registry.Store
	PeerID    func(context.Context) string
	Enrolled  func(string) bool
	ReadError func(http.ResponseWriter, *http.Request, error)
}

func (c CacheTransfer) Serve(w http.ResponseWriter, r *http.Request, targetFor func(context.Context, string) (*url.URL, error)) {
	key := r.PathValue("cache_key")
	path, valid := CachePath(key)
	if !valid {
		http.Error(w, "invalid cache key", http.StatusBadRequest)
		return
	}
	peer := c.PeerID(r.Context())
	actor, ok := session.ActorFrom(r.Context())
	if peer != "" {
		if !c.Enrolled(peer) {
			http.Error(w, "cache transfer requires mesh enrollment", http.StatusForbidden)
			return
		}
	} else if !ok || actor.Kind != "local" {
		http.Error(w, "cache transfer requires local or peer transport", http.StatusForbidden)
		return
	}
	expected := r.URL.Query().Get("hash")
	if expected != "" && !lockfile.ValidContentHash(expected) {
		http.Error(w, "invalid content hash", http.StatusBadRequest)
		return
	}
	ownHash, err := c.Store.Archive().LocalCacheHash(r.Context(), key)
	if err != nil {
		c.ReadError(w, r, err)
		return
	}
	if ownHash != "" && (expected == "" || expected == ownHash) {
		root := filepath.Join(c.Home, "cache", key)
		if info, err := os.Lstat(root); err == nil && info.IsDir() {
			actual, err := cache.TreeDigest(root)
			if err != nil {
				c.ReadError(w, r, err)
				return
			}
			if actual == ownHash {
				w.Header().Set("Content-Type", "application/x-tar")
				if err := cache.WritePeerTar(root, w); err != nil {
					if event := obs.From(r.Context()); event != nil {
						event.Fail(err)
					}
				}
				return
			}
			if event := obs.From(r.Context()); event != nil {
				event.Fail(errors.New("cache tree differs from its verified content hash"))
			}
			http.Error(w, "cache integrity mismatch", http.StatusConflict)
			return
		}
	}
	if library := c.Library; library != nil && expected != "" {
		pkg, err := library.SavedPackageByCacheKey(key, expected)
		if err != nil && !errors.Is(err, registry.ErrSavedUnavailable) {
			c.ReadError(w, r, errors.New("read verified Library package for cache transfer"))
			return
		}
		if err == nil {
			root, err := os.MkdirTemp("", "ap-library-cache-")
			if err != nil {
				c.ReadError(w, r, err)
				return
			}
			defer os.RemoveAll(root)
			if err := library.FillSavedPackage(pkg, root); err != nil {
				c.ReadError(w, r, errors.New("materialize verified Library package for cache transfer"))
				return
			}
			w.Header().Set("Content-Type", "application/x-tar")
			if err := cache.WritePeerTar(root, w); err != nil {
				obs.From(r.Context()).Fail(err)
			}
			return
		}
	}
	if peer != "" || expected == "" {
		http.Error(w, "cache entry unavailable", http.StatusNotFound)
		return
	}
	peers, err := c.Store.Archive().CacheHolders(r.Context(), key, expected)
	if err != nil {
		c.ReadError(w, r, err)
		return
	}
	for _, id := range peers {
		if !c.Enrolled(id) {
			continue
		}
		target, err := targetFor(r.Context(), id)
		if err != nil {
			continue
		}
		endpoint := target.JoinPath(path)
		endpoint.RawQuery = url.Values{"hash": {expected}}.Encode()
		request, err := http.NewRequestWithContext(r.Context(), http.MethodGet, endpoint.String(), nil)
		if err != nil {
			continue
		}
		request.Header.Set("traceparent", obs.TraceParent(r.Context()))
		client := &http.Client{Transport: Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
		response, err := client.Do(request)
		if err != nil {
			continue
		}
		if response.StatusCode != http.StatusOK {
			response.Body.Close()
			continue
		}
		w.Header().Set("Content-Type", "application/x-tar")
		_, err = io.Copy(w, io.LimitReader(response.Body, cache.MaxPeerTarBytes+1))
		response.Body.Close()
		if err != nil {
			if event := obs.From(r.Context()); event != nil {
				event.Fail(err)
			}
		}
		return
	}
	http.Error(w, "cache entry unavailable", http.StatusNotFound)
}
