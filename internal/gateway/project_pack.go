package gateway

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

type PackState struct {
	Location       string   `json:"location"`
	State          string   `json:"state"`
	AgentpackID    string   `json:"agentpack_id,omitempty"`
	DefinitionRoot string   `json:"definition_root,omitempty"`
	Heads          []string `json:"heads,omitempty"`
	Added          int      `json:"added"`
	Changed        int      `json:"changed"`
	Removed        int      `json:"removed"`
	PreviewDigest  string   `json:"preview_digest,omitempty"`
}

type PackAction struct {
	Key           string `json:"key"`
	Directory     string `json:"directory"`
	Action        string `json:"action"`
	PreviewDigest string `json:"preview_digest,omitempty"`
}

type packRefusal string

func (e packRefusal) Error() string { return string(e) }

func packIdentity(ctx context.Context, db *state.Store, directory string) (key, checkout, definition string, err error) {
	directory, err = filepath.EvalSymlinks(directory)
	if err != nil {
		return
	}
	checkout, definition = paths.CheckoutDefinition(directory)
	node, err := db.NodeID(ctx)
	if err != nil {
		return "", "", "", err
	}
	git, _ := paths.LookPathForBackground("git")
	key = network.ProjectKey(ctx, git, node, directory)
	return
}

func packHead(library *registry.Store, id string) (registry.Agentpack, registry.Revision, error) {
	pack, revisions, err := library.Get(id)
	if errors.Is(err, registry.ErrNotFound) {
		return pack, registry.Revision{}, nil
	}
	if err != nil {
		return pack, registry.Revision{}, err
	}
	if len(pack.Heads) != 1 {
		return pack, registry.Revision{}, nil
	}
	for _, revision := range revisions {
		if revision.ID == pack.Heads[0] {
			return pack, revision, nil
		}
	}
	return pack, registry.Revision{}, registry.ErrNotFound
}

func packState(ctx context.Context, library *registry.Store, home, key, directory string) (PackState, error) {
	_, repo := paths.CheckoutDefinition(directory)
	result := PackState{Location: "none", State: "none"}
	if repo != "" {
		result = PackState{Location: "repo", State: "ejected", DefinitionRoot: repo}
	}
	if library == nil || key == "" {
		return result, nil
	}
	row, err := library.StateStore().ProjectPack(ctx, key)
	if err != nil || row.Location == "" {
		return result, err
	}
	result.Location, result.AgentpackID = row.Location, row.AgentpackID
	pack, head, err := packHead(library, row.AgentpackID)
	if err != nil {
		return result, err
	}
	result.Heads = pack.Heads
	previewRoot := directory
	if checkout, _ := paths.CheckoutDefinition(directory); checkout != "" {
		previewRoot = checkout
	}
	result.PreviewDigest, _ = registry.PackDigest(previewRoot, "pack:"+row.Location+":"+head.ID)
	root := paths.FoldedPackRoot(home, key)
	switch {
	case row.Location == "agentpack":
		result.State, result.DefinitionRoot = "folded", root
		if len(pack.Heads) > 1 {
			result.State = "conflict"
		}
		if repo != "" {
			result.DefinitionRoot = repo
			if head.ID != "" {
				same, diff, err := registry.ComparePack(repo, head)
				if err != nil || !same {
					result.State = "conflict"
				}
				result.Added, result.Changed, result.Removed = len(diff.Add), len(diff.Update), len(diff.Remove)
			}
		}
	case repo == "":
		result.State, result.DefinitionRoot = "missing_here", root
	default:
		result.State = "ejected"
	}
	return result, nil
}

func (g *Gateway) projectPackState(ctx context.Context, key, directory string) PackState {
	if g.options.Library.Store != nil {
		if err := g.promoteLocalPack(ctx, key, directory); err != nil {
			recordPackError(ctx, "promote local pack", err)
		}
	}
	result, err := packState(ctx, g.options.Library.Store, g.options.Home, key, directory)
	if err == nil && result.Location != "none" {
		err = bindPackCheckout(g.options.Home, key, directory)
	}
	if err != nil {
		recordPackError(ctx, "read pack", err)
	}
	return result
}

func bindPackCheckout(home, key, directory string) error {
	root := paths.FoldedPackRoot(home, key)
	if !paths.IsRegularFile(paths.ManifestPath(root)) {
		return nil
	}
	if checkout, _ := paths.CheckoutDefinition(directory); checkout != "" {
		directory = checkout
	}
	current, found, err := environment.LoadBinding(directory)
	if err != nil || found && current.DefinitionRoot == root {
		return err
	}
	return environment.SaveBinding(environment.Binding{Environment: filepath.Base(root), DefinitionRoot: root, WorkspaceRoot: directory})
}

func (g *Gateway) packCheckouts(ctx context.Context, key, directory string) []string {
	if key == "" {
		return []string{directory}
	}
	candidates := []string{directory}
	if recent, err := network.RecentIn(ctx, g.store.Reader); err == nil {
		for _, info := range recent {
			if info.Directory != directory && !paths.RequiresUserAccess(info.Directory) {
				if current, _, _, _ := packIdentity(ctx, g.store, info.Directory); current == key {
					candidates = append(candidates, info.Directory)
				}
			}
		}
	}
	var result []string
	for _, candidate := range candidates {
		checkout, _ := paths.CheckoutDefinition(candidate)
		if checkout == "" {
			checkout = candidate
		}
		if slices.Contains(result, checkout) {
			continue
		}
		result = append(result, checkout)
		if entries, err := listWorktrees(ctx, checkout); err == nil {
			for _, entry := range entries {
				if !slices.Contains(result, entry.path) && !paths.RequiresUserAccess(entry.path) {
					result = append(result, entry.path)
				}
			}
		}
	}
	return result
}

func (g *Gateway) bindPackCheckouts(ctx context.Context, key, directory string) error {
	var errs []error
	for _, folder := range g.packCheckouts(ctx, key, directory) {
		if err := bindPackCheckout(g.options.Home, key, folder); err != nil {
			errs = append(errs, err)
		}
	}
	return errors.Join(errs...)
}

func capturePack(ctx context.Context, library *registry.Store, row state.ProjectPack, root, directory, parent string) (registry.Revision, error) {
	if _, err := (packSync.Service{}).LoadLock(root); err != nil {
		return registry.Revision{}, err
	}
	node, err := library.StateStore().NodeID(ctx)
	if err != nil {
		return registry.Revision{}, err
	}
	input, err := registry.ProjectCapture(root, directory, node, "")
	if err != nil {
		return registry.Revision{}, err
	}
	input.ID, input.Name = row.AgentpackID, row.Name
	if parent != "" {
		input.ParentIDs = []string{parent}
	}
	_, revision, err := library.Capture(input)
	return revision, err
}

func packStamp(root string) string { return filepath.Join(root, ".project-pack") }

func markPackMaterialized(root, revision string) error {
	digest, err := registry.PackDigest(root, revision)
	if err != nil {
		return err
	}
	return paths.WriteAtomic(packStamp(root), []byte(revision+" "+digest+"\n"), 0o600)
}

func writePackRevision(library *registry.Store, root string, revision registry.Revision) error {
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	if err := library.Restore(revision.AgentpackID, revision.ID, root, "", nil); err != nil {
		return err
	}
	return markPackMaterialized(root, revision.ID)
}

func (g *Gateway) serveProjectPack(w http.ResponseWriter, r *http.Request) {
	var input PackAction
	if !network.ReadJSON(w, r, &input) {
		return
	}
	ctx := r.Context()
	actor, _ := session.ActorFrom(ctx)
	if input.Key == "" || !filepath.IsAbs(input.Directory) || !g.startableDirectory(ctx, actor, input.Directory) {
		badRequest(w, "choose a checkout from this node")
		return
	}
	pack, err := g.movePack(ctx, input)
	if err != nil {
		recordPackError(ctx, "move pack", err)
		var refused packRefusal
		switch {
		case errors.Is(err, registry.ErrPreviewChanged):
			http.Error(w, err.Error(), http.StatusConflict)
		case errors.As(err, &refused):
			http.Error(w, refused.Error(), http.StatusUnprocessableEntity)
		default:
			http.Error(w, fmt.Sprint(obs.Redact(err.Error())), http.StatusUnprocessableEntity)
		}
		return
	}
	network.WriteJSON(w, map[string]PackState{"pack": pack})
}

func (g *Gateway) movePack(ctx context.Context, input PackAction) (PackState, error) {
	library := g.options.Library.Store
	if library == nil {
		return PackState{}, packRefusal("Library unavailable")
	}
	key, checkout, repo, err := packIdentity(ctx, g.store, input.Directory)
	if err != nil {
		return PackState{}, err
	}
	if checkout == "" {
		return PackState{}, packRefusal("Needs a Git repository")
	}
	if key == "" || input.Key != key {
		return PackState{}, registry.ErrPreviewChanged
	}
	if err := g.promoteLocalPack(ctx, key, checkout); err != nil {
		return PackState{}, err
	}
	if repo != "" && repo != checkout {
		return PackState{}, packRefusal("The pack must be at the checkout root")
	}
	root := paths.FoldedPackRoot(g.options.Home, key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return PackState{}, err
	}
	ctx, release, err := packSync.LockDefinition(ctx, root)
	if err != nil {
		return PackState{}, err
	}
	defer func() { _ = release() }()
	ctx, releaseCheckout, err := packSync.LockDefinition(ctx, checkout)
	if err != nil {
		return PackState{}, err
	}
	defer func() { _ = releaseCheckout() }()
	row, err := g.store.ProjectPack(ctx, key)
	if err != nil {
		return PackState{}, err
	}
	if row.AgentpackID == "" {
		row.AgentpackID, row.Name = registry.KeyedProjectID(key), filepath.Base(checkout)
	}
	pack, head, err := packHead(library, row.AgentpackID)
	if err != nil {
		return PackState{}, err
	}
	if len(pack.Heads) > 1 {
		return PackState{}, packRefusal("Resolve the Library heads before moving the pack")
	}
	preview, err := registry.PackDigest(checkout, "pack:"+row.Location+":"+head.ID)
	if err != nil {
		return PackState{}, err
	}
	if input.PreviewDigest != "" && input.PreviewDigest != preview {
		return PackState{}, registry.ErrPreviewChanged
	}
	switch input.Action {
	case "eject":
		if row.Location != "agentpack" || head.ID == "" {
			return PackState{}, packRefusal("This project has no folded pack to eject")
		}
		ejectDigest, err := library.CheckPackDestination(head, checkout)
		row.Location = "repo"
		if err != nil {
			return PackState{}, err
		}
		if err := library.Restore(row.AgentpackID, head.ID, checkout, ejectDigest, nil); err != nil {
			return PackState{}, err
		}
		if _, err := gitLine(ctx, checkout, "add", "--", paths.ManifestName, paths.LockfileName); err != nil {
			return PackState{}, err
		}
		if err := g.store.PutProjectPack(ctx, row); err != nil {
			return PackState{}, err
		}
	case "fold", "fold_again", "use_repo":
		if repo == "" {
			return PackState{}, packRefusal("This checkout has no pack to capture")
		}
		if input.Action != "use_repo" {
			if _, err := gitLine(ctx, checkout, "rm", "-n", "--", paths.ManifestName, paths.LockfileName); err != nil {
				return PackState{}, err
			}
		}
		revision, err := capturePack(ctx, library, row, checkout, checkout, head.ID)
		if err != nil {
			return PackState{}, err
		}
		if input.Action == "use_repo" {
			if err := writePackRevision(library, root, revision); err != nil {
				return PackState{}, err
			}
			row.Location = "repo"
			if err := g.store.PutProjectPack(ctx, row); err != nil {
				return PackState{}, err
			}
			if err := g.bindPackCheckouts(ctx, key, checkout); err != nil {
				return PackState{}, err
			}
		} else {
			fold := registry.PackFold{Key: key, Directory: checkout, Revision: revision.ID}
			if err := library.BeginPackFold(fold, revision); err != nil {
				return PackState{}, err
			}
			if err := g.finishPackFold(ctx, fold, row, revision); err != nil {
				return PackState{}, err
			}
		}
	default:
		return PackState{}, packRefusal("Unknown pack action")
	}
	if err := errors.Join(releaseCheckout(), release()); err != nil {
		return PackState{}, err
	}
	releaseCheckout, release = func() error { return nil }, func() error { return nil }
	if err := g.reloadPack(ctx, root, checkout); err != nil {
		return PackState{}, err
	}
	return packState(ctx, library, g.options.Home, key, checkout)
}

func (g *Gateway) finishPackFold(ctx context.Context, fold registry.PackFold, row state.ProjectPack, revision registry.Revision) error {
	root := paths.FoldedPackRoot(g.options.Home, fold.Key)
	if err := writePackRevision(g.options.Library.Store, root, revision); err != nil {
		return err
	}
	row.Location = "agentpack"
	if err := g.store.PutProjectPack(ctx, row); err != nil {
		return err
	}
	if err := g.bindPackCheckouts(ctx, fold.Key, fold.Directory); err != nil {
		return err
	}
	return g.options.Library.Store.FinishPackFold(fold, func() error {
		_, err := gitLine(ctx, fold.Directory, "rm", "--ignore-unmatch", "--", paths.ManifestName, paths.LockfileName)
		return err
	})
}

func recordPackError(ctx context.Context, operation string, err error) {
	_, event := obs.Start(ctx, "gateway.project_pack", operation)
	event.Fail(err)
	event.End()
}

// LocalProjectPack uses the same pack workflow from the local CLI.
func LocalProjectPack(ctx context.Context, home, directory, action string) (key string, pack PackState, checkouts []string, err error) {
	library, err := registry.New(home)
	if err != nil {
		return "", pack, nil, err
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: LibraryOptions{Store: library}}}
	key, _, _, err = packIdentity(ctx, g.store, directory)
	if err != nil {
		return key, pack, nil, err
	}
	if err := g.promoteLocalPack(ctx, key, directory); err != nil {
		return key, pack, nil, err
	}
	if action != "" {
		pack, err = g.movePack(ctx, PackAction{Key: key, Directory: directory, Action: action})
	} else {
		pack, err = packState(ctx, library, home, key, directory)
	}
	if err == nil {
		checkouts = g.packCheckouts(ctx, key, directory)
	}
	return key, pack, checkouts, err
}

func (g *Gateway) reloadPack(ctx context.Context, roots ...string) error {
	sessions, err := network.SessionsIn(ctx, g.store.Reader, g.options.Home)
	if err != nil {
		return err
	}
	for _, root := range roots {
		if _, err := network.RestartStaleSessions(ctx, g.options.Home, packSync.NewService(), root, sessions); err != nil {
			return errors.Join(ErrProjectReload, err)
		}
	}
	return nil
}

func packIsLocalElsewhere(key, node string) bool {
	return strings.HasPrefix(key, "local:") && !strings.HasPrefix(key, "local:"+node+":") || strings.HasPrefix(key, "dir:") && !strings.HasPrefix(key, "dir:"+node+":")
}

// EditLocalProjectPack applies package or settings edits at the selected definition.
// A first implicit install in Git creates the definition before publishing its binding.
func EditLocalProjectPack(ctx context.Context, home, directory, definition string, install bool, change func(context.Context, string) error) (string, error) {
	checkout, repo := paths.CheckoutDefinition(directory)
	if checkout == "" {
		return definition, editPackDefinition(ctx, definition, change)
	}
	foldedBase := paths.FoldedPathBase(definition, directory)
	creating := install && repo == "" && foldedBase == definition && (definition == directory || definition == checkout)
	if foldedBase == definition && repo != definition && definition != directory && definition != checkout {
		return definition, editPackDefinition(ctx, definition, change)
	}
	library, err := registry.New(home)
	if err != nil {
		return definition, err
	}
	defer library.Close()
	g := &Gateway{store: library.StateStore(), options: GatewayOptions{Home: home, Library: LibraryOptions{Store: library}}}
	key, checkout, repo, err := packIdentity(ctx, g.store, directory)
	if err != nil {
		return definition, err
	}
	if key == "" {
		return definition, editPackDefinition(ctx, definition, change)
	}
	if err := g.promoteLocalPack(ctx, key, checkout); err != nil {
		return definition, err
	}
	root := paths.FoldedPackRoot(home, key)
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return definition, err
	}

	held, release, err := packSync.LockDefinition(ctx, root)
	if err != nil {
		return definition, err
	}
	defer release()
	row, err := g.store.ProjectPack(ctx, key)
	if err != nil {
		return definition, err
	}
	if repo == "" && row.Location == "repo" {
		return definition, packRefusal("This branch has no pack files to edit")
	}
	if repo == "" && (creating || row.Location == "agentpack") || foldedBase != definition {
		definition = root
	}
	if row.AgentpackID == "" {
		row.AgentpackID, row.Name = registry.KeyedProjectID(key), filepath.Base(checkout)
	}
	if creating && definition == root {
		var unlock func() error
		held, unlock, err = packSync.LockDefinition(held, checkout)
		if err != nil {
			return definition, err
		}
		defer unlock()
		if _, current := paths.CheckoutDefinition(directory); current != "" {
			return definition, registry.ErrPreviewChanged
		}
	}
	if definition != root && row.Location == "agentpack" {
		// The checked-out branch has priority. Keep its edits local until conflict resolution.
		return definition, editPackDefinition(held, definition, change)
	}
	held, releaseDefinition, err := packSync.LockDefinition(held, definition)
	if err != nil {
		return definition, err
	}
	defer releaseDefinition()
	rollback, err := packSync.KeepProjectFiles(definition)
	if err != nil {
		return definition, err
	}
	if err := change(held, definition); err != nil {
		return definition, errors.Join(err, rollback())
	}
	if !paths.IsRegularFile(paths.ManifestPath(definition)) || !paths.IsRegularFile(paths.LockPath(definition)) {
		return definition, nil
	}
	parent := ""
	if definition == root {
		stamp, err := os.ReadFile(packStamp(root))
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return definition, errors.Join(err, rollback())
		}
		parent, _, _ = strings.Cut(strings.TrimSpace(string(stamp)), " ")
	}
	revision, err := capturePack(held, library, row, definition, checkout, parent)
	if err != nil {
		return definition, errors.Join(err, rollback())
	}
	if definition == root {
		row.Location = "agentpack"
		if err := markPackMaterialized(root, revision.ID); err != nil {
			return definition, err
		}
	} else {
		row.Location = "repo"
		if err := writePackRevision(library, root, revision); err != nil {
			return definition, err
		}
	}
	if err := g.store.PutProjectPack(held, row); err != nil {
		return definition, err
	}
	return definition, g.bindPackCheckouts(held, key, checkout)
}

func editPackDefinition(ctx context.Context, root string, change func(context.Context, string) error) error {
	ctx, release, err := packSync.LockDefinition(ctx, root)
	if err != nil {
		return err
	}
	defer release()
	return change(ctx, root)
}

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

// projectPacksDiscovered records bindings before package reads in newly discovered checkouts.
func (g *Gateway) projectPacksDiscovered(ctx context.Context, folders []network.RecentFolder) {
	if g.options.Library.Store == nil {
		return
	}
	for _, folder := range folders {
		if ctx.Err() != nil {
			return
		}
		if !folder.Available || folder.DetailsDeferred {
			continue
		}
		if key, _, _, err := packIdentity(ctx, g.store, folder.Directory); err == nil && key != "" {
			g.projectPackState(ctx, key, folder.Directory)
		}
	}
}
