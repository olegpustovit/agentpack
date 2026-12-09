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

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/manifest"
	"github.com/olegpustovit/agentpack/internal/mode"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
	"github.com/olegpustovit/agentpack/internal/state"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

var errArtifactMoveUnavailable = errors.New("moves require a standalone checkout and an unshared project pack")

type extractPackageRequest struct {
	projectPackageRequest
	PreviewDigest string `json:"preview_digest,omitempty"`
}

type putBackPackageRequest struct {
	Directory     string `json:"directory"`
	OperationID   string `json:"operation_id"`
	Receipt       string `json:"receipt"`
	PreviewDigest string `json:"preview_digest,omitempty"`
}

type artifactMovePreview struct {
	PreviewDigest string   `json:"preview_digest"`
	Paths         []string `json:"paths"`
	PackageName   string   `json:"package_name"`
	Definition    string   `json:"definition"`
	Modes         []string `json:"modes"`
}

type artifactMoveResult struct {
	registry.SavedPackage
	Extracted bool   `json:"extracted"`
	Receipt   string `json:"receipt"`
}

type artifactPutBackResult struct {
	Restored bool     `json:"restored"`
	Paths    []string `json:"paths"`
}

type artifactDestination struct {
	Checkout, Root, Identity, Parent string
	Folded                           bool
	Row                              state.ProjectPack
}

func (g *Gateway) artifactMoveDestination(ctx context.Context, directory string) (artifactDestination, error) {
	checkout, repo, err := g.artifactCheckout(ctx, directory)
	if err != nil {
		return artifactDestination{}, err
	}
	return g.artifactDestination(ctx, checkout, repo)
}

func (g *Gateway) artifactDestination(ctx context.Context, checkout, repo string) (artifactDestination, error) {
	result := artifactDestination{Checkout: checkout, Root: repo, Folded: repo == ""}
	if g.options.Library.Store == nil {
		return result, registry.ErrSavedUnavailable
	}
	git, err := os.Lstat(filepath.Join(checkout, ".git"))
	if err != nil || !git.IsDir() || repo != "" && repo != checkout {
		return result, errArtifactMoveUnavailable
	}
	worktrees, err := listWorktrees(ctx, checkout)
	if err != nil || len(worktrees) != 1 || worktrees[0].bare {
		return result, errArtifactMoveUnavailable
	}
	result.Identity, err = artifactCheckoutID(checkout)
	if err != nil {
		return result, err
	}
	key, _, _, err := packIdentity(ctx, g.store, checkout)
	if err != nil {
		return result, err
	}
	folded := paths.FoldedPackRoot(g.options.Home, key)
	binding, found, err := environment.LoadBinding(checkout)
	if err != nil {
		return result, err
	}
	if found && binding.DefinitionRoot != folded && binding.DefinitionRoot != checkout {
		return result, errArtifactMoveUnavailable
	}
	if !result.Folded {
		return result, nil
	}
	if key == "" || len(g.packCheckouts(ctx, key, checkout)) != 1 {
		return result, errArtifactMoveUnavailable
	}
	var elsewhere bool
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM sessions WHERE project_key=? AND node_id<>"+state.LocalNodeSQL+")", key).Scan(&elsewhere); err != nil {
		return result, err
	}
	if elsewhere {
		return result, errArtifactMoveUnavailable
	}
	result.Root = folded
	result.Row, err = g.store.ProjectPack(ctx, key)
	if err != nil {
		return result, err
	}
	if result.Row.Location != "" && result.Row.Location != "agentpack" {
		return result, errArtifactMoveUnavailable
	}
	if result.Row.AgentpackID == "" {
		result.Row.AgentpackID, result.Row.Name = registry.KeyedProjectID(key), filepath.Base(checkout)
	}
	pack, head, err := packHead(g.options.Library.Store, result.Row.AgentpackID)
	if err != nil {
		return result, err
	}
	if len(pack.Heads) > 1 {
		return result, errArtifactMoveUnavailable
	}
	parent, clean, err := materializedPack(folded)
	if err != nil {
		return result, err
	}
	if !clean || head.ID != parent {
		return result, errArtifactMoveUnavailable
	}
	result.Parent = parent
	return result, nil
}

func (g *Gateway) lockArtifactDestination(ctx context.Context, dir artifactDestination) (context.Context, func(), error) {
	root := dir.Root
	if dir.Folded {
		info, err := os.Lstat(root)
		if errors.Is(err, os.ErrNotExist) {
			root = dir.Checkout
		} else if err != nil {
			return ctx, nil, err
		} else if !info.IsDir() {
			return ctx, nil, errArtifactMoveUnavailable
		}
	}
	held, release, err := packSync.LockArtifactDefinition(ctx, root)
	if err != nil {
		return ctx, nil, err
	}
	held, releaseCheckout, err := packSync.LockArtifactDefinition(held, dir.Checkout)
	if err != nil {
		release()
		return ctx, nil, err
	}
	return held, func() { releaseCheckout(); release() }, nil
}

func (g *Gateway) serveExtractProjectArtifacts(w http.ResponseWriter, r *http.Request) {
	if !g.allowProjectArtifacts(w, r) {
		return
	}
	var in extractPackageRequest
	r.Body = http.MaxBytesReader(w, r.Body, 256<<10)
	if !network.ReadJSON(w, r, &in) {
		return
	}
	result, err := g.extractProjectArtifacts(r.Context(), in)
	if err != nil {
		writeProjectArtifactError(w, r, err)
		return
	}
	network.WriteJSON(w, result)
}

func (g *Gateway) servePutBackProjectArtifacts(w http.ResponseWriter, r *http.Request) {
	if !g.allowProjectArtifacts(w, r) {
		return
	}
	var in putBackPackageRequest
	r.Body = http.MaxBytesReader(w, r.Body, 8192)
	if !network.ReadJSON(w, r, &in) {
		return
	}
	result, err := g.putBackProjectArtifacts(r.Context(), in)
	if err != nil {
		writeProjectArtifactError(w, r, err)
		return
	}
	network.WriteJSON(w, result)
}

func (g *Gateway) extractProjectArtifacts(ctx context.Context, in extractPackageRequest) (any, error) {
	operation, valid := artifactOperationID(in.OperationID)
	if !valid || len(in.Items) == 0 || len(in.Items) > cache.PortableTreeMaxFiles {
		return nil, registry.ErrSavedInput
	}
	lookupRepo, _, err := g.artifactCheckout(ctx, in.Directory)
	if err != nil {
		return nil, err
	}
	if g.options.Library.Store == nil {
		return nil, registry.ErrSavedUnavailable
	}
	slices.SortFunc(in.Items, func(a, b projectPackageSelection) int { return strings.Compare(a.ID, b.ID) })
	in.Directory, in.OperationID = lookupRepo, operation
	digest := artifactJSONDigest(in.projectPackageRequest)
	if result, ok, err := g.replayArtifactMove(ctx, lookupRepo, operation, digest, in.PreviewDigest); ok || err != nil {
		return result, err
	}
	dir, err := g.artifactMoveDestination(ctx, lookupRepo)
	if err != nil {
		return nil, err
	}
	if dir.Folded && in.PreviewDigest != "" {
		info, err := os.Lstat(dir.Root)
		if errors.Is(err, os.ErrNotExist) {
			if err := os.MkdirAll(dir.Root, 0o700); err != nil {
				return nil, err
			}
		} else if err != nil || !info.IsDir() {
			return nil, errArtifactMoveUnavailable
		}
	}
	ctx, release, err := g.lockArtifactDestination(ctx, dir)
	if err != nil {
		return nil, err
	}
	defer release()
	if again, err := g.artifactMoveDestination(ctx, lookupRepo); err != nil || again != dir {
		return nil, registry.ErrPreviewChanged
	}
	if result, ok, err := g.replayArtifactMove(ctx, lookupRepo, operation, digest, in.PreviewDigest); ok || err != nil {
		return result, err
	}
	if err := g.recoverOtherArtifactMoves(ctx, dir, operation); err != nil {
		return nil, err
	}
	inventory, err := staging.DiscoverProjectArtifacts(dir.Checkout)
	if err != nil {
		return nil, err
	}
	items, err := selectProjectArtifacts(in.Items, inventory)
	if err != nil {
		return nil, err
	}
	plan, err := newArtifactMove(dir, operation, digest, items)
	if err != nil {
		return nil, err
	}
	plan.IndexBefore, err = cleanArtifactIndex(ctx, dir.Checkout, plan.filePaths())
	if err != nil {
		return nil, err
	}
	plan.Head, err = gitLine(ctx, dir.Checkout, "rev-parse", "HEAD")
	if err != nil {
		return nil, errArtifactGit
	}
	project, locked, err := artifactDefinition(plan.Before)
	if err != nil {
		return nil, err
	}
	name, err := g.artifactMoveName(in.projectPackageRequest)
	if err != nil {
		return nil, err
	}
	if err := competingArtifactProviders(locked, items); err != nil {
		return nil, err
	}
	modes, err := artifactModes(dir.Checkout, project, locked, items)
	if err != nil {
		return nil, err
	}
	plan.Modes = projectModeNames(project)
	plan.Review = artifactJSONDigest(struct {
		Plan  artifactMoveJournal
		Name  string
		Items []projectPackageSelection
		Modes map[string]map[string]bool
	}{plan, name, in.Items, modes})
	preview := plan.preview(name)
	if in.PreviewDigest == "" {
		return preview, nil
	}
	if in.PreviewDigest != plan.Review {
		return nil, registry.ErrPreviewChanged
	}
	saved, err := g.saveProjectPackage(ctx, in.projectPackageRequest)
	if err != nil {
		return nil, err
	}
	plan.Package = saved
	pin := cache.LibraryPackage(saved.ID, saved.Commit, saved.Name, saved.ContentHash)
	pin.Direct = true
	if err := g.cacheArtifactPin(pin); err != nil {
		return nil, err
	}
	if err := plan.candidateDefinition(pin, false); err != nil {
		return nil, err
	}
	if err := plan.verifyBeforeMove(pin, modes); err != nil {
		return nil, err
	}
	if err := plan.validateFiles(false); err != nil {
		return nil, err
	}
	if again, err := cleanArtifactIndex(ctx, dir.Checkout, plan.filePaths()); err != nil || again != plan.IndexBefore {
		return nil, registry.ErrPreviewChanged
	}
	if err := g.applyArtifactMove(ctx, &plan, modes); err != nil {
		return nil, err
	}
	return plan.result(), nil
}

func projectModeNames(project *manifest.Manifest) []string {
	if project == nil {
		return []string{mode.DefaultName}
	}
	return project.ListModeNames()
}

func (g *Gateway) artifactMoveName(input projectPackageRequest) (string, error) {
	if input.PackageID == "" {
		if !registry.ValidSavedPackageName(input.Name) || input.ExpectedRevision != "" {
			return "", registry.ErrSavedInput
		}
		return input.Name, nil
	}
	if input.Name != "" {
		return "", registry.ErrSavedInput
	}
	heads, err := g.options.Library.Store.SavedHeads()
	if err != nil {
		return "", err
	}
	for _, head := range heads {
		if head.ID == input.PackageID {
			return head.Name, nil
		}
	}
	return "", registry.ErrPreviewChanged
}

func competingArtifactProviders(lock lockfile.PackLock, items []staging.ProjectArtifact) error {
	matches, complete := staging.ArtifactDuplicates(lock, items)
	if !complete || len(matches) != 0 {
		return packSync.ErrLibraryConflict
	}
	return nil
}

func (g *Gateway) cacheArtifactPin(pin lockfile.Package) error {
	ready, err := cache.EnsureLockCached(pin, g.options.Library.Store.FillSavedPackage)
	if err != nil {
		return err
	}
	if !ready {
		return registry.ErrSavedUnavailable
	}
	return nil
}

func artifactJSONDigest(value any) string {
	data, _ := json.Marshal(value)
	return fmt.Sprintf("%x", sha256.Sum256(data))
}
