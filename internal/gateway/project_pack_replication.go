package gateway

import (
	"context"
	"fmt"
	"net/http"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func (g *Gateway) recoverPackFolds(ctx context.Context) {
	library := g.options.Library.Store
	folds, err := library.PendingPackFolds()
	if err != nil {
		recordPackError(ctx, "read fold journals", err)
		return
	}
	for _, fold := range folds {
		if err := g.recoverPackFold(ctx, fold); err != nil {
			recordPackError(ctx, "recover fold", err)
		}
	}
}

func (g *Gateway) recoverPackFold(ctx context.Context, fold registry.PackFold) error {
	library := g.options.Library.Store
	key, checkout, _, err := packIdentity(ctx, g.store, fold.Directory)
	if err != nil {
		return err
	}
	if key != fold.Key || checkout != fold.Directory {
		return registry.ErrPreviewChanged
	}
	root := paths.FoldedPackRoot(g.options.Home, key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	held, release, err := packSync.LockDefinition(ctx, root)
	if err != nil {
		return err
	}
	defer release()
	held, releaseCheckout, err := packSync.LockDefinition(held, checkout)
	if err != nil {
		return err
	}
	defer releaseCheckout()
	pending, err := library.PendingPackFolds()
	if err != nil || !slices.Contains(pending, fold) {
		return err
	}
	row, err := g.store.ProjectPack(held, key)
	if err != nil {
		return err
	}
	if row.AgentpackID == "" {
		row.AgentpackID, row.Name = registry.KeyedProjectID(key), filepath.Base(checkout)
	}
	if fold.Revision == "" {
		if _, clean, err := materializedPack(root); err != nil || !clean {
			if err != nil {
				return err
			}
			return fmt.Errorf("Restore the materialized pack before retrying the interrupted fold (%w)", registry.ErrPreviewChanged)
		}
		if _, err := library.CheckPackFold(fold, false); err != nil {
			return err
		}
		if _, err := gitLine(held, checkout, "rm", "-n", "--", paths.ManifestName, paths.LockfileName); err != nil {
			return err
		}
		revision, err := capturePack(held, library, row, checkout, checkout, "")
		if err != nil {
			return err
		}
		fold.Revision = revision.ID
		if err := library.BeginPackFold(fold, revision); err != nil {
			return err
		}
		return g.finishPackFold(held, fold, row, revision)
	}
	revision, _, err := library.Preview(row.AgentpackID, fold.Revision, checkout)
	if err != nil {
		return err
	}
	return g.finishPackFold(held, fold, row, revision)
}

func (g *Gateway) reconcileProjectPacks(ctx context.Context) {
	library := g.options.Library.Store
	if library == nil {
		return
	}
	g.recoverPackFolds(ctx)
	g.recoverPackEjects(ctx)
	packs, err := g.store.ProjectPacks(ctx)
	if err != nil {
		recordPackError(ctx, "list folded packs", err)
		return
	}
	node, err := g.nodeID(ctx)
	if err != nil {
		recordPackError(ctx, "read node", err)
		return
	}
	for _, row := range packs {
		if packIsLocalElsewhere(row.Key, node) {
			continue
		}
		if err := g.reconcileProjectPack(ctx, row); err != nil {
			recordPackError(ctx, "materialize pack", err)
		}
	}
}

func (g *Gateway) reconcileProjectPack(ctx context.Context, row state.ProjectPack) error {
	root := paths.FoldedPackRoot(g.options.Home, row.Key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	library := g.options.Library.Store
	changed := false
	if err := editPackDefinition(ctx, root, func(ctx context.Context, _ string) error {
		row, err := g.store.ProjectPack(ctx, row.Key)
		if err != nil || row.AgentpackID == "" {
			return err
		}
		parent, err := preservePackEdits(ctx, library, row, root)
		if err != nil {
			return err
		}
		pack, head, err := packHead(library, row.AgentpackID)
		if err != nil {
			return err
		}
		if len(pack.Heads) > 1 {
			if err := library.MergeHeads(); err != nil {
				return err
			}
			_, head, err = packHead(library, row.AgentpackID)
		}
		if err != nil || head.ID == "" || head.ID == parent {
			return err
		}
		if err := writePackRevision(library, root, head); err != nil {
			return err
		}
		changed = true
		return nil
	}); err != nil {
		return err
	}
	if changed {
		return g.reloadPack(ctx, root)
	}
	return nil
}

func (g *Gateway) runProjectPacks(ctx context.Context) {
	if g.options.Library.Store == nil {
		return
	}
	g.reconcileProjectPacks(ctx)
	ticker := time.NewTicker(time.Minute)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			g.reconcileProjectPacks(ctx)
		}
	}
}

func (g *Gateway) promoteLocalPack(ctx context.Context, key, directory string) error {
	if key == "" || strings.HasPrefix(key, "local:") || strings.HasPrefix(key, "dir:") {
		return nil
	}
	node, err := g.nodeID(ctx)
	if err != nil {
		return err
	}
	git, _ := paths.LookPathForBackground("git")
	common := network.ProjectCommonDir(ctx, git, directory)
	if common == "" {
		return nil
	}
	// A pack recorded before its key was known: under the local repository, or under an origin GitHub has since renamed.
	for _, oldKey := range []string{"local:" + node + ":" + common, network.RemoteOrigin(ctx, git, directory)} {
		if oldKey == "" || oldKey == key {
			continue
		}
		if err := g.promotePack(ctx, node, oldKey, key, directory); err != nil {
			return err
		}
	}
	return nil
}

func (g *Gateway) promotePack(ctx context.Context, node, oldKey, key, directory string) error {
	previous, err := g.store.ProjectPack(ctx, oldKey)
	if err != nil {
		return err
	}
	if previous.Location == "" {
		hasApps, err := g.store.HasProjectApps(ctx, oldKey)
		if err != nil || !hasApps {
			return err
		}
		clashes, err := g.store.RekeySessions(ctx, oldKey, key)
		logAppClashes(ctx, clashes)
		return err
	}
	oldRoot, newRoot := paths.FoldedPackRoot(g.options.Home, oldKey), paths.FoldedPackRoot(g.options.Home, key)
	if err := paths.EnsurePrivateDirectory(newRoot); err != nil {
		return err
	}
	library := g.options.Library.Store
	err = editPackDefinition(ctx, oldRoot, func(ctx context.Context, _ string) error {
		return editPackDefinition(ctx, newRoot, func(ctx context.Context, _ string) error {
			previous, err := g.store.ProjectPack(ctx, oldKey)
			if err != nil || previous.Location == "" {
				return err
			}
			row, err := g.store.ProjectPack(ctx, key)
			if err != nil {
				return err
			}
			if row.Location == "" {
				row.Location, row.Name = previous.Location, previous.Name
			}
			row.AgentpackID = registry.KeyedProjectID(key)
			input, err := registry.ProjectCapture(oldRoot, directory, node, "")
			if err != nil {
				return err
			}
			input.ID, input.Name, input.Independent = row.AgentpackID, row.Name, true
			_, revision, err := library.Capture(input)
			if err != nil {
				return err
			}
			if !paths.IsRegularFile(paths.ManifestPath(newRoot)) {
				if err := writePackRevision(library, newRoot, revision); err != nil {
					return err
				}
			}
			if err := library.MergeHeads(); err != nil {
				return err
			}
			clashes, err := g.store.PromoteProjectPack(ctx, oldKey, row)
			logAppClashes(ctx, clashes)
			return err
		})
	})
	if err != nil {
		return err
	}
	return g.bindPackCheckouts(ctx, key, directory)
}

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
			logAppClashes(ctx, clashes)
		}
	}
	if err != nil {
		obs.From(ctx).Fail(fmt.Errorf("rekey moved project origins: %w", err))
	}
}

// logAppClashes records app or environment names that two project keys both defined; the newer won.
func logAppClashes(ctx context.Context, clashes []string) {
	if len(clashes) != 0 {
		obs.From(ctx).Fail(fmt.Errorf("project rekey kept the newer of clashing app definitions: %s", strings.Join(clashes, ", ")))
	}
}
