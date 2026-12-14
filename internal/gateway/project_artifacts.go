package gateway

import (
	"context"
	"io"

	"github.com/olegpustovit/agentpack/internal/gateway/projectartifacts"
)

func (g *Gateway) registerProjectArtifacts(mux routeRegistrar) {
	projectartifacts.New(g.options.Home, g.store, g.options.Library.Store, projectartifacts.Host{
		KnownDirectory: g.knownDirectory,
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
	}).Register(mux)
}
