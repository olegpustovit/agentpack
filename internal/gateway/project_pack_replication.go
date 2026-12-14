package gateway

import (
	"context"
	"fmt"
	"net/http"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
)

// runProjectOrigins follows GitHub renames and transfers: it asks GitHub for the names CanonicalOrigin
// queued and moves this node's sessions to the current key, which replication carries to peers.
func (g *Gateway) runProjectOrigins(ctx context.Context, interval time.Duration) {
	client := &http.Client{Timeout: 10 * time.Second}
	g.rekeyMovedOrigins(ctx)
	for {
		// The first lookup waits an interval, so a short-lived gateway never contacts GitHub.
		select {
		case <-ctx.Done():
			return
		case <-time.After(interval):
		}
		if network.ResolvePendingOrigins(ctx, client) {
			projectGitMu.Lock()
			clear(projectIdentityCache)
			projectGitMu.Unlock()
			g.found.mu.Lock()
			g.found.at = time.Time{}
			g.found.mu.Unlock()
		}
		g.rekeyMovedOrigins(ctx)
	}
}

func (g *Gateway) rekeyMovedOrigins(ctx context.Context) {
	keys, err := g.store.OwnGitHubProjectKeys(ctx)
	for _, key := range keys {
		if moved := network.CanonicalOrigin(key); moved != key && err == nil {
			var clashes []string
			clashes, err = g.store.RekeySessions(ctx, key, moved)
			projectartifacts.LogAppClashes(ctx, clashes)
		}
	}
	if err != nil {
		obs.From(ctx).Fail(fmt.Errorf("rekey moved project origins: %w", err))
	}
}
