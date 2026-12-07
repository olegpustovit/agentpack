package gateway

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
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
		stamp, err := os.ReadFile(packStamp(root))
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		parent, previous, _ := strings.Cut(strings.TrimSpace(string(stamp)), " ")
		if parent != "" && row.Location == "agentpack" {
			digest, err := registry.PackDigest(root, parent)
			if err != nil {
				return err
			}
			if digest != previous {
				_, target, err := packHead(library, row.AgentpackID)
				if err != nil {
					return err
				}
				if target.ID != "" && target.ID != parent {
					if _, err := library.CheckPackDestination(target, root); err == nil {
						return markPackMaterialized(root, target.ID)
					}
				}
				revision, err := capturePack(ctx, library, row, root, root, parent)
				if err != nil {
					return err
				}
				if err := markPackMaterialized(root, revision.ID); err != nil {
					return err
				}
				parent = revision.ID
				if err := library.MergeHeads(); err != nil {
					return err
				}
			}
		}
		_, head, err := packHead(library, row.AgentpackID)
		if err != nil || head.ID == "" || head.ID == parent {
			return err
		}
		if parent == "" && paths.IsRegularFile(paths.ManifestPath(root)) {
			same, _, err := registry.ComparePack(root, head)
			if err != nil {
				return err
			}
			if !same {
				return packRefusal("The environment changed without a recorded materialized revision")
			}
			return markPackMaterialized(root, head.ID)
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
	g.captureRepoPacks(ctx)
	ticker := time.NewTicker(time.Minute)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			g.captureRepoPacks(ctx)
			g.reconcileProjectPacks(ctx)
		}
	}
}

// captureRepoPacks snapshots the active checkout for each repository; the copy in Git still wins.
func (g *Gateway) captureRepoPacks(ctx context.Context) {
	recent, err := network.RecentIn(ctx, g.store.Reader)
	if err != nil {
		recordPackError(ctx, "list checkout packs", err)
		return
	}
	seen := map[string]bool{}
	for _, entry := range recent {
		if ctx.Err() != nil {
			return
		}
		if paths.RequiresUserAccess(entry.Directory) || backgroundGitDeferred(entry.Directory) {
			continue
		}
		_, definition := paths.CheckoutDefinition(entry.Directory)
		if definition == "" || !paths.IsRegularFile(paths.ManifestPath(definition)) || !paths.IsRegularFile(paths.LockPath(definition)) {
			continue
		}
		key, checkout, _, err := packIdentity(ctx, g.store, entry.Directory)
		if err != nil || key == "" || seen[key] || checkout != "" && definition != checkout {
			continue
		}
		seen[key] = true
		if err := g.captureRepoPack(ctx, key, definition); err != nil {
			recordPackError(ctx, "capture checkout pack", err)
		}
	}
}

func (g *Gateway) captureRepoPack(ctx context.Context, key, definition string) error {
	library := g.options.Library.Store
	row, err := g.store.ProjectPack(ctx, key)
	if err != nil || row.Location == "agentpack" {
		return err
	}
	_, head, err := packHead(library, registry.KeyedProjectID(key))
	if err != nil {
		return err
	}
	if head.ID != "" {
		same, _, err := registry.ComparePack(definition, head)
		if err != nil || same {
			return err
		}
	}
	root := paths.FoldedPackRoot(g.options.Home, key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	return editPackDefinition(ctx, root, func(ctx context.Context, _ string) error {
		current, err := g.store.ProjectPack(ctx, key)
		if err != nil || current.Location == "agentpack" {
			return err
		}
		return editPackDefinition(ctx, definition, func(ctx context.Context, _ string) error {
			current.Location = "repo"
			if current.AgentpackID == "" {
				current.AgentpackID, current.Name = registry.KeyedProjectID(key), filepath.Base(definition)
			}
			revision, err := capturePack(ctx, library, current, definition, definition, "")
			if err != nil {
				return err
			}
			if err := writePackRevision(library, root, revision); err != nil {
				return err
			}
			return g.store.PutProjectPack(ctx, current)
		})
	})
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
	oldKey := "local:" + node + ":" + common
	previous, err := g.store.ProjectPack(ctx, oldKey)
	if err != nil || previous.Location == "" {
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
			return g.store.PromoteProjectPack(ctx, oldKey, row)
		})
	})
	if err != nil {
		return err
	}
	return g.bindPackCheckouts(ctx, key, directory)
}
