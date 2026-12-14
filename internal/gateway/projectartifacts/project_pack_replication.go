package projectartifacts

import (
	"context"
	"fmt"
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

func (g *Service) recoverPackFolds(ctx context.Context) {
	library := g.library
	folds, err := library.PendingPackFolds()
	if err != nil {
		RecordPackError(ctx, "read fold journals", err)
		return
	}
	for _, fold := range folds {
		if err := g.RecoverPackFold(ctx, fold); err != nil {
			RecordPackError(ctx, "recover fold", err)
		}
	}
}

func (g *Service) RecoverPackFold(ctx context.Context, fold registry.PackFold) error {
	library := g.library
	key, checkout, _, err := PackIdentity(ctx, g.store, fold.Directory)
	if err != nil {
		return err
	}
	if key != fold.Key || checkout != fold.Directory {
		return registry.ErrPreviewChanged
	}
	root := paths.FoldedPackRoot(g.home, key)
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
		if _, err := network.GitLine(held, checkout, "rm", "-n", "--", paths.ManifestName, paths.LockfileName); err != nil {
			return err
		}
		revision, err := CapturePack(held, library, row, checkout, checkout, "")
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

func (g *Service) ReconcileProjectPacks(ctx context.Context) {
	library := g.library
	if library == nil {
		return
	}
	g.recoverPackFolds(ctx)
	g.recoverPackEjects(ctx)
	packs, err := g.store.ProjectPacks(ctx)
	if err != nil {
		RecordPackError(ctx, "list folded packs", err)
		return
	}
	node, err := g.host.NodeID(ctx)
	if err != nil {
		RecordPackError(ctx, "read node", err)
		return
	}
	for _, row := range packs {
		if packIsLocalElsewhere(row.Key, node) {
			continue
		}
		if err := g.reconcileProjectPack(ctx, row); err != nil {
			RecordPackError(ctx, "materialize pack", err)
		}
	}
}

func (g *Service) reconcileProjectPack(ctx context.Context, row state.ProjectPack) error {
	root := paths.FoldedPackRoot(g.home, row.Key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	library := g.library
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
		pack, head, err := PackHead(library, row.AgentpackID)
		if err != nil {
			return err
		}
		if len(pack.Heads) > 1 {
			if err := library.MergeHeads(); err != nil {
				return err
			}
			_, head, err = PackHead(library, row.AgentpackID)
		}
		if err != nil || head.ID == "" || head.ID == parent {
			return err
		}
		if err := WritePackRevision(library, root, head); err != nil {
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

func (g *Service) RunProjectPacks(ctx context.Context) {
	if g.library == nil {
		return
	}
	g.ReconcileProjectPacks(ctx)
	ticker := time.NewTicker(time.Minute)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			g.ReconcileProjectPacks(ctx)
		}
	}
}

func (g *Service) promoteLocalPack(ctx context.Context, key, directory string) error {
	if key == "" || strings.HasPrefix(key, "local:") || strings.HasPrefix(key, "dir:") {
		return nil
	}
	node, err := g.host.NodeID(ctx)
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

func (g *Service) promotePack(ctx context.Context, node, oldKey, key, directory string) error {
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
		LogAppClashes(ctx, clashes)
		return err
	}
	oldRoot, newRoot := paths.FoldedPackRoot(g.home, oldKey), paths.FoldedPackRoot(g.home, key)
	if err := paths.EnsurePrivateDirectory(newRoot); err != nil {
		return err
	}
	library := g.library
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
				if err := WritePackRevision(library, newRoot, revision); err != nil {
					return err
				}
			}
			if err := library.MergeHeads(); err != nil {
				return err
			}
			clashes, err := g.store.PromoteProjectPack(ctx, oldKey, row)
			LogAppClashes(ctx, clashes)
			return err
		})
	})
	if err != nil {
		return err
	}
	return g.BindPackCheckouts(ctx, key, directory)
}

// LogAppClashes records app or environment names that two project keys both defined; the newer won.
func LogAppClashes(ctx context.Context, clashes []string) {
	if len(clashes) != 0 {
		obs.From(ctx).Fail(fmt.Errorf("project rekey kept the newer of clashing app definitions: %s", strings.Join(clashes, ", ")))
	}
}
