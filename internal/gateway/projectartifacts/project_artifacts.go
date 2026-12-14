package projectartifacts

import (
	"errors"
	"net/http"
	"os"

	"github.com/olegpustovit/agentpack/internal/environment"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/staging"
)

type projectArtifact struct {
	staging.ProjectArtifact
	Duplicates []staging.ArtifactDuplicate `json:"duplicates"`
	Saved      []artifactSaved             `json:"saved"`
}

type artifactSaved struct {
	ID       string `json:"id"`
	Name     string `json:"name"`
	Revision string `json:"revision"`
	State    string `json:"state"`
}

type projectArtifactListing struct {
	Directory      string               `json:"directory"`
	Items          []projectArtifact    `json:"items"`
	Extracted      []artifactExtraction `json:"extracted,omitempty"`
	DuplicateCheck string               `json:"duplicate_check,omitempty"`
	Extraction     struct {
		Allowed bool   `json:"allowed"`
		Reason  string `json:"reason,omitempty"`
	} `json:"extraction"`
}

func (g *Service) serveProjectArtifacts(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	if !g.allowProjectArtifacts(w, r) {
		return
	}
	directory := r.URL.Query().Get("directory")
	checkout, definition, err := g.artifactCheckout(ctx, directory)
	if err != nil {
		g.writeProjectArtifactError(w, r, err)
		return
	}
	items, err := staging.DiscoverProjectArtifacts(checkout)
	if err != nil {
		g.host.Fail(w, r, errors.New("inventory project artifacts"))
		return
	}
	repoDefinition := definition
	if definition == "" {
		key, _, _, err := PackIdentity(ctx, g.store, checkout)
		if err != nil {
			g.host.Fail(w, r, errors.New("locate effective project pack"))
			return
		}
		definition = paths.FoldedPackRoot(g.home, key)
		if binding, found, err := environment.LoadBinding(checkout); err == nil && found {
			identity, err := network.FolderIdentity(checkout)
			if err == nil && network.SameFolder(binding.FolderID, identity) {
				definition = binding.DefinitionRoot
			}
		}
	}
	lock, err := lockfile.Load(definition)
	matches, complete := staging.ArtifactDuplicates(lock, items)
	result := projectArtifactListing{Directory: directory, Items: make([]projectArtifact, 0, len(items))}
	if !complete || err != nil && !errors.Is(err, os.ErrNotExist) {
		result.DuplicateCheck = "incomplete"
	}
	if _, err := g.artifactDestination(ctx, checkout, repoDefinition); err == nil {
		result.Extraction.Allowed = true
	} else {
		result.Extraction.Reason = "move_unavailable"
	}
	if g.library != nil {
		receipts, err := g.artifactExtractions(checkout)
		if err != nil {
			g.writeProjectArtifactError(w, r, err)
			return
		}
		result.Extracted = extractedWithActivePins(receipts, lock)
	}
	saved := map[string][]artifactSaved{}
	if library := g.library; library != nil {
		heads, err := library.SavedHeads()
		if err != nil {
			g.writeProjectArtifactError(w, r, err)
			return
		}
		node, err := g.host.NodeID(ctx)
		if err != nil {
			g.writeProjectArtifactError(w, r, err)
			return
		}
		identity, err := artifactCheckoutID(checkout)
		if err != nil {
			g.writeProjectArtifactError(w, r, err)
			return
		}
		hashes := make(map[string]string, len(items))
		for _, item := range items {
			hashes[item.ID] = item.ContentHash
		}
		for _, head := range heads {
			revision, err := library.SavedSource(head.Revision)
			if err != nil {
				g.writeProjectArtifactError(w, r, err)
				return
			}
			if revision.SourceNode != node || revision.Project != checkout || revision.SavedPackage.Checkout != identity {
				continue
			}
			for _, item := range revision.SavedPackage.Items {
				current, exists := hashes[item.ID]
				if !exists {
					continue
				}
				state := "changed"
				if current == item.ContentHash {
					state = "saved"
				}
				saved[item.ID] = append(saved[item.ID], artifactSaved{ID: head.ID, Name: head.Name, Revision: head.Revision, State: state})
			}
		}
	}
	for _, item := range items {
		result.Items = append(result.Items, projectArtifact{ProjectArtifact: item, Duplicates: append([]staging.ArtifactDuplicate{}, matches[item.ID]...), Saved: append([]artifactSaved{}, saved[item.ID]...)})
	}
	network.WriteJSON(w, result)
}

func artifactError(w http.ResponseWriter, r *http.Request, status int, code, message string) {
	payload := map[string]string{"code": code, "message": message}
	if event := obs.From(r.Context()); event != nil {
		payload["trace_id"] = event.TraceID
		event.Fail(errors.New(code))
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	network.WriteJSON(w, payload)
}
