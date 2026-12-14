package gateway

import (
	"context"
	"net/http"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
)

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
