package gateway

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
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
	if err != nil {
		return result, err
	}
	if row.Location == "" {
		if repo != "" {
			return result, nil
		}
		config, err := library.StateStore().ProjectAppConfig(ctx, key)
		if err != nil || len(config.Apps) == 0 && len(config.Env) == 0 {
			return result, err
		}
		result.Location, result.State = "agentpack", "folded"
		root, _ := paths.CheckoutDefinition(directory)
		if root == "" {
			root = directory
		}
		_, head, err := packHead(library, registry.KeyedProjectID(key))
		if err != nil {
			return result, err
		}
		result.PreviewDigest, err = appPackPreview(root, "", head.ID, config)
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
	config, err := library.StateStore().ProjectAppConfig(ctx, key)
	if err != nil {
		return result, err
	}
	result.PreviewDigest, err = appPackPreview(previewRoot, row.Location, head.ID, config)
	if err != nil {
		return result, err
	}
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
	if err == nil && result.Location != "none" && (result.Location != "agentpack" || result.DefinitionRoot != "") {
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
	if err != nil {
		return err
	}
	if found {
		relative, err := filepath.Rel(filepath.Join(home, "environments"), current.DefinitionRoot)
		if err != nil || !filepath.IsLocal(relative) || relative == "." || current.FolderID == "" {
			return nil
		}
	}
	id, err := network.FolderIdentity(directory)
	if err != nil {
		return err
	}
	if found && current.DefinitionRoot == root && current.FolderID == id {
		return nil
	}
	return environment.SaveBinding(environment.Binding{Environment: filepath.Base(root), DefinitionRoot: root, WorkspaceRoot: directory, FolderID: id})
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
	if _, err := manifest.Load(root); err != nil {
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

func markPackMaterialized(library *registry.Store, root string, revision registry.Revision) error {
	digest, err := library.MaterializedPackDigest(revision, root)
	if err != nil {
		return err
	}
	return paths.WriteAtomic(packStamp(root), []byte(revision.ID+" "+digest+"\n"), 0o600)
}

// materializedPack checks both files against the last published snapshot, including deletions.
func materializedPack(root string) (parent string, clean bool, err error) {
	stamp, err := paths.ReadRegularMetadata(packStamp(root))
	if errors.Is(err, os.ErrNotExist) {
		for _, file := range []string{paths.ManifestPath(root), paths.LockPath(root)} {
			if _, err := os.Lstat(file); !errors.Is(err, os.ErrNotExist) {
				return "", false, err
			}
		}
		return "", true, nil
	}
	if err != nil {
		return "", false, err
	}
	parent, previous, ok := strings.Cut(strings.TrimSpace(string(stamp)), " ")
	if !ok || parent == "" || previous == "" {
		return "", false, packRefusal("Invalid materialized pack stamp")
	}
	digest, err := registry.PackDigest(root, parent)
	return parent, digest == previous, err
}

func preservePackEdits(ctx context.Context, library *registry.Store, row state.ProjectPack, root string) (string, error) {
	parent, clean, err := materializedPack(root)
	if err != nil || clean {
		return parent, err
	}
	if parent == "" {
		return "", packRefusal("The environment changed without a recorded materialized revision")
	}
	revision, err := capturePack(ctx, library, row, root, root, parent)
	if err != nil {
		return "", err
	}
	return revision.ID, markPackMaterialized(library, root, revision)
}

func writePackRevision(library *registry.Store, root string, revision registry.Revision) error {
	parent, clean, err := materializedPack(root)
	if err != nil {
		return err
	}
	if !clean {
		return packRefusal("The materialized pack changed; retry after preserving its edits")
	}
	if parent == revision.ID {
		return nil
	}
	if err := paths.EnsurePrivateDirectory(root); err != nil {
		return err
	}
	if err := library.Restore(revision.AgentpackID, revision.ID, root, "", nil); err != nil {
		return err
	}
	return markPackMaterialized(library, root, revision)
}

func (g *Gateway) serveProjectPack(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	var input PackAction
	if !network.ReadJSON(w, r, &input) {
		if event := obs.From(ctx); event != nil {
			event.Fail(errors.New("invalid project pack request"))
		}
		return
	}
	actor, _ := session.ActorFrom(ctx)
	if input.Key == "" || !filepath.IsAbs(input.Directory) || !g.startableDirectory(ctx, actor, input.Directory) {
		err := errors.New("choose a checkout from this node")
		if event := obs.From(ctx); event != nil {
			event.Fail(err)
		}
		badRequest(w, err.Error())
		return
	}
	pack, err := g.movePack(ctx, input)
	if err != nil {
		if event := obs.From(ctx); event != nil {
			event.Fail(packFailure(err))
		}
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
	ejects, err := library.PendingPackEjects()
	if err != nil {
		return PackState{}, err
	}
	for _, eject := range ejects {
		if eject.Directory != checkout {
			continue
		}
		if err := g.recoverPackEject(ctx, eject); err != nil {
			return PackState{}, err
		}
		_, repo = paths.CheckoutDefinition(checkout)
	}
	folds, err := library.PendingPackFolds()
	if err != nil {
		return PackState{}, err
	}
	for _, fold := range folds {
		if fold.Directory != checkout {
			continue
		}
		if err := g.recoverPackFold(ctx, fold); err != nil {
			return PackState{}, err
		}
		if input.Action == "fold" || input.Action == "fold_again" {
			return packState(ctx, library, g.options.Home, key, checkout)
		}
		_, repo = paths.CheckoutDefinition(checkout)
		break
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
	if input.Action == "fold" || input.Action == "fold_again" || input.Action == "use_repo" {
		if _, err := preservePackEdits(ctx, library, row, root); err != nil {
			return PackState{}, err
		}
	}
	pack, head, err := packHead(library, row.AgentpackID)
	if err != nil {
		return PackState{}, err
	}
	if len(pack.Heads) > 1 {
		return PackState{}, packRefusal("Resolve the Library heads before moving the pack")
	}
	config, err := g.store.ProjectAppConfig(ctx, key)
	if err != nil {
		return PackState{}, err
	}
	preview, err := appPackPreview(checkout, row.Location, head.ID, config)
	if err != nil {
		return PackState{}, err
	}
	if input.PreviewDigest != "" && input.PreviewDigest != preview {
		return PackState{}, registry.ErrPreviewChanged
	}
	switch input.Action {
	case "eject":
		if row.Location == "" && (len(config.Apps) != 0 || len(config.Env) != 0) && repo == "" {
			if head.ID == "" {
				head, err = g.initAppPack(ctx, row, root, checkout)
			} else {
				row.Location = "agentpack"
				err = g.store.PutProjectPack(ctx, row)
			}
			if err != nil {
				return PackState{}, err
			}
			row.Location = "agentpack"
		}
		if row.Location != "agentpack" || head.ID == "" {
			return PackState{}, packRefusal("This project has no folded pack to eject")
		}
		if head.NeedsLocalConfiguration {
			return PackState{}, packRefusal("Move local values to an MCP connection or other local configuration before ejecting")
		}
		if err := g.ejectPack(ctx, row, head, checkout, config); err != nil {
			return PackState{}, err
		}
	case "fold", "fold_again", "use_repo":
		if repo == "" {
			return PackState{}, packRefusal("This checkout has no pack to capture")
		}
		fold := registry.PackFold{Key: key, Directory: checkout}
		if input.Action != "use_repo" {
			if _, err := (packSync.Service{}).LoadLock(checkout); err != nil {
				return PackState{}, err
			}
			if _, err := gitLine(ctx, checkout, "rm", "-n", "--", paths.ManifestName, paths.LockfileName); err != nil {
				return PackState{}, err
			}
			if err := library.BeginPackFold(fold, registry.Revision{}); err != nil {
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
			if err := g.putPackWithApps(ctx, row, root); err != nil {
				return PackState{}, err
			}
			if err := g.bindPackCheckouts(ctx, key, checkout); err != nil {
				return PackState{}, err
			}
		} else {
			fold.Revision = revision.ID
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
	parent, clean, err := materializedPack(root)
	if err != nil {
		return err
	}
	if !clean {
		return fmt.Errorf("Restore the materialized pack before retrying the interrupted fold (%w)", registry.ErrPreviewChanged)
	}
	published := row.Location == "agentpack" && parent == revision.ID
	if _, err := g.options.Library.Store.CheckPackFold(fold, published); err != nil {
		return err
	}
	_, head, err := packHead(g.options.Library.Store, row.AgentpackID)
	if err != nil {
		return err
	}
	if head.ID != revision.ID {
		return fmt.Errorf("The Library head changed during the interrupted fold (%w)", registry.ErrPreviewChanged)
	}
	if err := writePackRevision(g.options.Library.Store, root, revision); err != nil {
		return err
	}
	row.Location = "agentpack"
	if err := g.putPackWithApps(ctx, row, root); err != nil {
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
	event.Fail(packFailure(err))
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
	parent, err := preservePackEdits(held, library, row, root)
	if err != nil {
		return definition, err
	}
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
	if definition != root {
		parent = ""
	}
	revision, err := capturePack(held, library, row, definition, checkout, parent)
	if err != nil {
		return definition, errors.Join(err, rollback())
	}
	if definition == root {
		row.Location = "agentpack"
		if err := markPackMaterialized(library, root, revision); err != nil {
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

func packFailure(err error) error {
	var refusal packRefusal
	if errors.Is(err, registry.ErrPreviewChanged) {
		return registry.ErrPreviewChanged
	}
	if errors.As(err, &refusal) {
		return refusal
	}
	return errors.New("project pack operation failed")
}

func appPackPreview(directory, location, head string, config manifest.AppConfig) (string, error) {
	data, err := json.Marshal(config)
	if err != nil {
		return "", err
	}
	return registry.PackDigest(directory, fmt.Sprintf("pack:%s:%s:%x", location, head, sha256.Sum256(data)))
}

func (g *Gateway) putPackWithApps(ctx context.Context, row state.ProjectPack, root string) error {
	definition, err := manifest.Load(root)
	if err != nil {
		return err
	}
	if definition == nil {
		return registry.ErrPreviewChanged
	}
	return g.store.PutProjectPackWithApps(ctx, row, definition.AppConfig)
}

func (g *Gateway) initAppPack(ctx context.Context, row state.ProjectPack, root, checkout string) (registry.Revision, error) {
	const version = "0.0.1"
	if !paths.IsRegularFile(paths.ManifestPath(root)) {
		if err := manifest.WriteStub(root, row.Name, version); err != nil {
			return registry.Revision{}, err
		}
	}
	if !paths.IsRegularFile(paths.LockPath(root)) {
		if err := lockfile.Init(root, row.Name, version); err != nil {
			return registry.Revision{}, err
		}
	}
	library := g.options.Library.Store
	head, err := capturePack(ctx, library, row, root, checkout, "")
	if err != nil {
		return head, err
	}
	if err := markPackMaterialized(library, root, head); err != nil {
		return head, err
	}
	row.Location = "agentpack"
	return head, g.store.PutProjectPack(ctx, row)
}

func (g *Gateway) publishArtifactPack(ctx context.Context, row state.ProjectPack, root, checkout, parent string) error {
	library := g.options.Library.Store
	pack, head, err := packHead(library, row.AgentpackID)
	if err != nil {
		return err
	}
	if len(pack.Heads) > 1 {
		return registry.ErrPreviewChanged
	}
	if head.ID != parent {
		same, _, err := registry.ComparePack(root, head)
		if err != nil || !same {
			return registry.ErrPreviewChanged
		}
		parent = head.ID
	}
	revision, err := capturePack(ctx, library, row, root, checkout, parent)
	if err != nil {
		return err
	}
	if err := markPackMaterialized(library, root, revision); err != nil {
		return err
	}
	row.Location = "agentpack"
	if err := g.store.PutProjectPack(ctx, row); err != nil {
		return err
	}
	return bindPackCheckout(g.options.Home, row.Key, checkout)
}
