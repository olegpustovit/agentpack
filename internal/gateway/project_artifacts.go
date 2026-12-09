package gateway

import (
	"errors"
	"net/http"
	"os"
	"path/filepath"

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
	Directory      string            `json:"directory"`
	Items          []projectArtifact `json:"items"`
	DuplicateCheck string            `json:"duplicate_check,omitempty"`
	Extraction     struct {
		Allowed bool   `json:"allowed"`
		Reason  string `json:"reason,omitempty"`
	} `json:"extraction"`
}

func (g *Gateway) serveProjectArtifacts(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	allowed, err := g.isOwner(ctx)
	if err != nil {
		fail(w, r, errors.New("check project artifact access"))
		return
	}
	if !allowed {
		http.NotFound(w, r)
		return
	}
	directory := r.URL.Query().Get("directory")
	if !g.knownDirectory(ctx, directory) {
		artifactError(w, r, http.StatusNotFound, "unknown_folder", "Choose a known project checkout.")
		return
	}
	resolved, err := filepath.EvalSymlinks(directory)
	if err != nil {
		artifactError(w, r, http.StatusNotFound, "unknown_folder", "The project checkout is unavailable.")
		return
	}
	checkout, definition := paths.CheckoutDefinition(resolved)
	if checkout != resolved {
		artifactError(w, r, http.StatusNotFound, "unknown_folder", "Choose the root of a known project checkout.")
		return
	}
	items, err := staging.DiscoverProjectArtifacts(checkout)
	if err != nil {
		fail(w, r, errors.New("inventory project artifacts"))
		return
	}
	if definition == "" {
		key, _, _, err := packIdentity(ctx, g.store, checkout)
		if err != nil {
			fail(w, r, errors.New("locate effective project pack"))
			return
		}
		definition = paths.FoldedPackRoot(g.options.Home, key)
	}
	lock, err := lockfile.Load(definition)
	matches, complete := staging.ArtifactDuplicates(lock, items)
	result := projectArtifactListing{Directory: directory, Items: make([]projectArtifact, 0, len(items))}
	if !complete || err != nil && !errors.Is(err, os.ErrNotExist) {
		result.DuplicateCheck = "incomplete"
	}
	result.Extraction.Reason = "move_unavailable"
	for _, item := range items {
		result.Items = append(result.Items, projectArtifact{ProjectArtifact: item, Duplicates: append([]staging.ArtifactDuplicate{}, matches[item.ID]...), Saved: []artifactSaved{}})
	}
	network.WriteJSON(w, result)
}

func artifactError(w http.ResponseWriter, r *http.Request, status int, code, message string) {
	if event := obs.From(r.Context()); event != nil {
		event.Fail(errors.New(code))
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	network.WriteJSON(w, map[string]string{"code": code, "message": message})
}
