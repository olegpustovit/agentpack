package projectartifacts

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/staging"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
	"golang.org/x/sync/errgroup"
)

type projectPackageSelection struct {
	ID          string `json:"id"`
	ContentHash string `json:"content_hash"`
}

type projectPackageRequest struct {
	Directory        string                    `json:"directory"`
	Items            []projectPackageSelection `json:"items"`
	OperationID      string                    `json:"operation_id"`
	Name             string                    `json:"name,omitempty"`
	PackageID        string                    `json:"package_id,omitempty"`
	ExpectedRevision string                    `json:"expected_revision,omitempty"`
}

var errUnknownArtifactFolder = errors.New("choose a known project checkout")
var errArtifactBlocked = errors.New("a selected item cannot be packaged")
var errArtifactReference = errors.New("a selected item has an outside reference")
var errArtifactPeers = errors.New("all enrolled gateways must support saved Library packages")

func (g *Service) allowProjectArtifacts(w http.ResponseWriter, r *http.Request) bool {
	allowed, err := g.host.IsOwner(r.Context())
	if err != nil {
		g.host.Fail(w, r, errors.New("check project artifact access"))
		return false
	}
	if !allowed {
		http.NotFound(w, r)
		return false
	}
	return true
}

func (g *Service) artifactCheckout(ctx context.Context, directory string) (string, string, error) {
	if !g.host.KnownCheckout(ctx, directory) {
		return "", "", errUnknownArtifactFolder
	}
	resolved, err := filepath.EvalSymlinks(directory)
	if err != nil {
		return "", "", errUnknownArtifactFolder
	}
	checkout, definition := paths.CheckoutDefinition(resolved)
	if checkout != resolved {
		return "", "", errUnknownArtifactFolder
	}
	return checkout, definition, nil
}

func artifactCheckoutID(checkout string) (string, error) {
	identity, err := network.FolderIdentity(checkout)
	if err != nil || identity == "" {
		return "", errUnknownArtifactFolder
	}
	return fmt.Sprintf("%x", sha256.Sum256([]byte(checkout+"\x00"+identity))), nil
}

func (g *Service) serveSaveProjectPackage(w http.ResponseWriter, r *http.Request) {
	if !g.allowProjectArtifacts(w, r) {
		return
	}
	var in projectPackageRequest
	r.Body = http.MaxBytesReader(w, r.Body, 256<<10)
	if !network.ReadJSON(w, r, &in) {
		return
	}
	result, err := g.saveProjectPackage(r.Context(), in)
	if err != nil {
		g.writeProjectArtifactError(w, r, err)
		return
	}
	network.WriteJSON(w, result)
}

func (g *Service) saveProjectPackage(ctx context.Context, in projectPackageRequest) (registry.SavedPackage, error) {
	result := registry.SavedPackage{}
	library := g.library
	if library == nil {
		return result, registry.ErrSavedUnavailable
	}
	operation, valid := artifactOperationID(in.OperationID)
	if !valid || len(in.Items) == 0 || len(in.Items) > cache.PortableTreeMaxFiles {
		return result, registry.ErrSavedInput
	}
	checkout, _, err := g.artifactCheckout(ctx, in.Directory)
	if err != nil {
		return result, err
	}
	before, err := artifactCheckoutID(checkout)
	if err != nil {
		return result, err
	}
	node, err := g.host.NodeID(ctx)
	if err != nil {
		return result, err
	}
	in.Directory, in.OperationID = checkout, operation
	slices.SortFunc(in.Items, func(a, b projectPackageSelection) int { return strings.Compare(a.ID, b.ID) })
	encoded, err := json.Marshal(in)
	if err != nil {
		return result, err
	}
	request := registry.SavePackageInput{ID: in.PackageID, ExpectedRevision: in.ExpectedRevision, Name: in.Name, Node: node, Directory: checkout, Operation: operation, RequestDigest: fmt.Sprintf("%x", sha256.Sum256(encoded)), Source: registry.SavedPackageSource{Checkout: before}}
	if prior, ok, err := library.ReplaySavedPackage(request); ok || err != nil {
		return prior, err
	}
	if err := g.checkSavedPackagePeers(ctx, library, node); err != nil {
		return result, err
	}
	ctx, release, err := packSync.LockDefinition(ctx, checkout)
	if err != nil {
		return result, err
	}
	defer release()
	if after, err := artifactCheckoutID(checkout); err != nil || after != before {
		return result, registry.ErrPreviewChanged
	}
	inventory, err := staging.DiscoverProjectArtifacts(checkout)
	if err != nil {
		return result, err
	}
	selected, err := selectProjectArtifacts(in.Items, inventory)
	if err != nil {
		return result, err
	}
	for _, item := range selected {
		request.Source.Items = append(request.Source.Items, registry.SavedPackageItem{ID: item.ID, Paths: item.Paths, ContentHash: item.ContentHash})
		request.Files = append(request.Files, item.Files...)
	}
	if after, err := artifactCheckoutID(checkout); err != nil || after != before {
		return result, registry.ErrPreviewChanged
	}
	return library.SavePackage(ctx, request)
}

func artifactOperationID(operation string) (string, bool) {
	if len(operation) == 36 && operation[8] == '-' && operation[13] == '-' && operation[18] == '-' && operation[23] == '-' {
		operation = strings.ReplaceAll(operation, "-", "")
	}
	operation = strings.ToLower(operation)
	return operation, len(operation) == 32 && cache.IsLibraryHex(operation)
}

func selectProjectArtifacts(selection []projectPackageSelection, inventory []staging.ProjectArtifact) ([]staging.ProjectArtifact, error) {
	byID := make(map[string]staging.ProjectArtifact, len(inventory))
	for _, item := range inventory {
		byID[item.ID] = item
	}
	selected := make([]staging.ProjectArtifact, 0, len(selection))
	for i, pick := range selection {
		if !strings.HasPrefix(pick.ContentHash, lockfile.ContentHashPrefix) || !lockfile.ValidContentHash(pick.ContentHash) || i > 0 && selection[i-1].ID == pick.ID {
			return nil, registry.ErrSavedInput
		}
		item, ok := byID[pick.ID]
		if !ok {
			return nil, registry.ErrPreviewChanged
		}
		for _, blocker := range item.Blockers {
			switch blocker.Code {
			case "outside_reference":
				return nil, errArtifactReference
			case "too_large":
				return nil, registry.ErrSavedTooLarge
			default:
				return nil, errArtifactBlocked
			}
		}
		if item.ContentHash != pick.ContentHash {
			return nil, registry.ErrPreviewChanged
		}
		selected = append(selected, item)
	}
	return selected, nil
}

func (g *Service) checkSavedPackagePeers(ctx context.Context, library *registry.Store, node string) error {
	peers, err := library.ListPeers()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	group, ctx := errgroup.WithContext(ctx)
	group.SetLimit(8)
	client := &http.Client{Transport: mesh.Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	for _, peer := range peers {
		if !peer.Mesh || peer.Node == node {
			continue
		}
		group.Go(func() error {
			target, err := g.host.TailnetTarget(ctx, peer.Node)
			if err != nil {
				return nil
			}
			req, err := http.NewRequestWithContext(ctx, http.MethodGet, target.JoinPath("/api/identity").String(), nil)
			if err != nil {
				return errArtifactPeers
			}
			response, err := client.Do(req)
			if refusesSavedPackages(response, err) {
				return errArtifactPeers
			}
			return nil
		})
	}
	return group.Wait()
}

// Only a peer that answers can be proven old; an unreachable one (a sleeping laptop) must not block saves.
func refusesSavedPackages(response *http.Response, err error) bool {
	if err != nil {
		return false
	}
	defer response.Body.Close()
	var identity struct {
		SavedPackages bool `json:"saved_packages"`
	}
	return response.StatusCode != http.StatusOK || json.NewDecoder(response.Body).Decode(&identity) != nil || !identity.SavedPackages
}

func (g *Service) serveDeleteSavedPackage(w http.ResponseWriter, r *http.Request) {
	if !g.allowProjectArtifacts(w, r) {
		return
	}
	library := g.library
	if library == nil {
		g.writeProjectArtifactError(w, r, registry.ErrSavedUnavailable)
		return
	}
	if err := library.DeleteSavedPackage(r.PathValue("id")); err != nil {
		g.writeProjectArtifactError(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"removed": true})
}

func (g *Service) servePackageCatalog(w http.ResponseWriter, r *http.Request) {
	var local []registry.SavedPackage
	if g.library != nil {
		allowed, err := g.host.IsOwner(r.Context())
		if err == nil && allowed {
			local, err = g.library.SavedHeads()
		}
		if err != nil && obs.From(r.Context()) != nil {
			obs.From(r.Context()).Fail(errors.New("list Library package offers"))
		}
	}
	registry.LibraryCatalog.ServeWithLibrary(w, r, local)
}

func (g *Service) writeProjectArtifactError(w http.ResponseWriter, r *http.Request, err error) {
	var integrity *cache.IntegrityError
	switch {
	case errors.As(err, &integrity), errors.Is(err, registry.ErrSavedIntegrity):
		artifactError(w, r, 409, "integrity_error", "A package failed content verification.")
	case errors.Is(err, g.host.ReloadError):
		artifactError(w, r, 503, "reload_failed", "The dependency was installed. A session could not reload.")
	case errors.Is(err, errUnknownArtifactFolder):
		artifactError(w, r, 404, "unknown_folder", "Choose a known project checkout.")
	case errors.Is(err, registry.ErrNotFound):
		artifactError(w, r, 404, "not_found", "The Library package was not found.")
	case errors.Is(err, registry.ErrSavedInput):
		artifactError(w, r, 400, "invalid_input", "Review the package name, selection, and operation ID.")
	case errors.Is(err, registry.ErrSavedNameTaken):
		artifactError(w, r, 409, "name_taken", "That Library package name is already in use.")
	case errors.Is(err, registry.ErrSavedRemoved):
		artifactError(w, r, 409, "library_removed", "The Library package was removed.")
	case errors.Is(err, registry.ErrPreviewChanged):
		artifactError(w, r, 409, "source_changed", "List the folder again and review the current selection.")
	case errors.Is(err, errArtifactMoveUnavailable):
		artifactError(w, r, 409, "source_conflict", "Move out and Put back require a standalone checkout and an unshared pack.")
	case errors.Is(err, errArtifactGit):
		artifactError(w, r, 409, "source_conflict", "Resolve Git operations and keep selected paths clean and tracked before moving them.")
	case errors.Is(err, errArtifactBlocked), errors.Is(err, packSync.ErrLibraryConflict):
		artifactError(w, r, 409, "source_conflict", "A selected item has a packaging conflict.")
	case errors.Is(err, errArtifactReference):
		artifactError(w, r, 422, "outside_reference", "A selected item references a file outside the package item.")
	case errors.Is(err, registry.ErrSavedTooLarge):
		artifactError(w, r, 413, "package_too_large", "The selected files exceed the Library package size limit.")
	case errors.Is(err, registry.ErrSavedUnavailable):
		artifactError(w, r, 503, "revision_unavailable", "The Library revision is not available here. Retry after replication.")
	case errors.Is(err, errArtifactPeers):
		artifactError(w, r, 503, "needs_update", "Bring enrolled gateways online and update them before saving a package.")
	default:
		g.host.Fail(w, r, errors.New("apply project artifact operation"))
	}
}

func (g *Service) serveInstallPackage(w http.ResponseWriter, r *http.Request) {
	var input struct {
		Directory     string `json:"directory"`
		Spec          string `json:"spec"`
		PreviewDigest string `json:"preview_digest"`
		Restart       *bool  `json:"restart"`
	}
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if !g.host.KnownDirectory(r.Context(), input.Directory) || input.Spec == "" {
		http.Error(w, "choose a recent folder and package", 400)
		return
	}
	isLibrary := strings.HasPrefix(strings.TrimSpace(input.Spec), cache.LibraryModulePrefix)
	if isLibrary && !g.allowProjectArtifacts(w, r) {
		return
	}
	if err := g.host.Install(r.Context(), input.Directory, input.Spec, input.Restart == nil || *input.Restart, input.PreviewDigest); err != nil {
		if isLibrary {
			g.writeProjectArtifactError(w, r, err)
			return
		}
		if errors.Is(err, registry.ErrPreviewChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		g.host.Fail(w, r, err)
		return
	}
	network.WriteJSON(w, map[string]bool{"installed": true})
}
