package gateway

import (
	"context"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
	"github.com/olegpustovit/agentpack/internal/network"
)

func (g *Gateway) projectsService() *projectartifacts.Service {
	return projectartifacts.New(g.options.Home, g.store, g.options.Library.Store, projectartifacts.Host{
		KnownDirectory:     g.knownDirectory,
		StartableDirectory: g.startableDirectory,
		AppLifecycle:       &g.appLifecycle,
		AppSecret:          g.appSecret,
		AppGitIdentity:     g.appGitIdentity,
		AppConfigChanged:   func() { g.emitEvent(eventMessage{Topic: "state", Tables: []string{"project_app_configs"}}) },
		IsMCP:              func(ctx context.Context) bool { return callerOf(ctx) == callerMCP },
		KnownWorktree:      g.knownWorktree,
		WithinCheckout:     withinCheckout,
		Install: func(ctx context.Context, directory, spec string, restart bool, preview string) error {
			return g.options.Install(ctx, directory, spec, restart, preview)
		},
		IsOwner: g.isOwner,
		KnownCheckout: func(ctx context.Context, directory string) bool {
			return g.knownDirectory(ctx, directory) || g.recognizedProjectCheckout(ctx, directory)
		},
		NodeID:        g.nodeID,
		TailnetTarget: g.tailnetTarget,
		StandaloneCheckout: func(ctx context.Context, checkout string) bool {
			worktrees, err := network.ListWorktrees(ctx, checkout)
			return err == nil && len(worktrees) == 1 && !worktrees[0].Bare
		},
		ProjectsChanged: func() { g.emitEvent(eventMessage{Topic: "projects"}) },
		Fail:            fail,
	})
}
