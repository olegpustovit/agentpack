package gateway

import (
	"context"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
	"time"
)

func (g *Gateway) runContentLocations(ctx context.Context, interval time.Duration) {
	if g.logs != nil {
		node, _ := g.store.NodeID(ctx)
		ctx = obs.WithSink(ctx, g.logs, obs.BuildMetadata(g.options.Version, node, "gateway", state.SchemaVersion()))
	}
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		scanCtx, event := obs.Start(ctx, "cache.advertise", "verified package locations")
		if err := g.cacheTransfer().AdvertiseLocations(scanCtx); err != nil && ctx.Err() == nil {
			event.Fail(err)
			event.End()
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}
