package gateway

import (
	"context"
	"io"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
)

func (g *Gateway) projectsService() *projectartifacts.Service {
	return projectartifacts.New(g.options.Home, g.store, g.options.Library.Store, projectartifacts.Host{
		KnownDirectory:   g.knownDirectory,
		AppLifecycle:     &g.appLifecycle,
		AppSecret:        g.appSecret,
		AppConfigChanged: func() { g.emitEvent(eventMessage{Topic: "state", Tables: []string{"project_app_configs"}}) },
		IdentifyProject: func(ctx context.Context, directory string) (string, string, string, error) {
			return packIdentity(ctx, g.store, directory)
		},
		IsLinkedCheckout: func(ctx context.Context, checkout string) bool {
			entries, err := listWorktrees(ctx, checkout)
			return err == nil && len(entries) > 0 && filepath.Clean(entries[0].path) != checkout
		},
		IsMCP:          func(ctx context.Context) bool { return callerOf(ctx) == callerMCP },
		KnownWorktree:  g.knownWorktree,
		PromotePack:    g.promoteLocalPack,
		WithinCheckout: withinCheckout,
		Install: func(ctx context.Context, directory, spec string, restart bool, preview string) error {
			return g.options.Install(ctx, directory, spec, restart, preview)
		},
		ReloadError: ErrProjectReload,
		IsOwner:     g.isOwner,
		KnownCheckout: func(ctx context.Context, directory string) bool {
			return g.knownDirectory(ctx, directory) || g.recognizedProjectCheckout(ctx, directory)
		},
		NodeID:        g.nodeID,
		TailnetTarget: g.tailnetTarget,
		StandaloneCheckout: func(ctx context.Context, checkout string) bool {
			worktrees, err := listWorktrees(ctx, checkout)
			return err == nil && len(worktrees) == 1 && !worktrees[0].bare
		},
		PackIdentity: func(ctx context.Context, directory string) (string, error) {
			key, _, _, err := packIdentity(ctx, g.store, directory)
			return key, err
		},
		PackCheckouts: g.packCheckouts,
		FoldedParent: func(root, id string) (string, bool, error) {
			pack, head, err := packHead(g.options.Library.Store, id)
			if err != nil || len(pack.Heads) > 1 {
				return "", false, err
			}
			parent, clean, err := materializedPack(root)
			return parent, clean && head.ID == parent, err
		},
		PublishFolded:   g.publishArtifactPack,
		ReloadPack:      g.reloadPack,
		ProjectsChanged: func() { g.emitEvent(eventMessage{Topic: "projects"}) },
		Git: func(ctx context.Context, dir string, env []string, input io.Reader, args ...string) (string, error) {
			return runGitInput(ctx, gitTimeout, dir, env, input, args...)
		},
		Fail: fail,
	})
}
