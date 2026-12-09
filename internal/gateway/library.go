package gateway

import (
	"context"
	"errors"
	"net/http"
	"os"
	"time"

	"github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/registry"
)

type SaveAgentpackInput struct {
	Directory   string `json:"directory"`
	Name        string `json:"name,omitempty"`
	AgentpackID string `json:"agentpack_id,omitempty"`
	Label       string `json:"label,omitempty"`
	Mode        string `json:"mode,omitempty"`
	AutoCapture bool   `json:"auto_capture"`
}

type SavedAgentpack struct {
	Agentpack registry.Agentpack `json:"agentpack"`
	Revision  registry.Revision  `json:"revision"`
}

type LibraryOptions struct {
	Store      *registry.Store
	Bootstrap  func() error
	Save       func(context.Context, SaveAgentpackInput) (SavedAgentpack, error)
	Preview    func(context.Context, string, string, string) (registry.DiffResult, error)
	Restore    func(context.Context, string, string, string, bool, string) error
	DraftState func(context.Context, registry.Draft) (registry.DraftState, error)
}

func (g *Gateway) registerLibrary(mux routeRegistrar) {
	library := g.options.Library
	mux.HandleFunc("GET /api/library/catalog", g.servePackageCatalog)
	mux.HandleFunc("POST /api/library/packages", g.serveSaveProjectPackage)
	mux.HandleFunc("DELETE /api/library/packages/{id}", g.serveDeleteSavedPackage)
	if library.Store == nil {
		mux.HandleFunc("/api/library/", func(w http.ResponseWriter, r *http.Request) {
			http.Error(w, "library unavailable", http.StatusServiceUnavailable)
		})
		return
	}
	mux.HandleFunc("GET /api/library/packages", func(w http.ResponseWriter, r *http.Request) {
		if err := bootstrapLibrary(library); err != nil {
			libraryResponse(w, nil, err)
			return
		}
		value, err := library.Store.ListPackages()
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("GET /api/library/agentpacks", func(w http.ResponseWriter, r *http.Request) {
		if err := bootstrapLibrary(library); err != nil {
			libraryResponse(w, nil, err)
			return
		}
		if r.URL.Query().Get("include") == "revisions" {
			value, err := agentpacksWithRevisions(library.Store)
			libraryResponse(w, value, err)
			return
		}
		value, err := library.Store.ListAgentpacks()
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("GET /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		pack, revisions, err := library.Store.Get(r.PathValue("id"))
		libraryResponse(w, agentpackWithRevisions{pack, revisions}, err)
	})
	mux.HandleFunc("POST /api/library/agentpacks", func(w http.ResponseWriter, r *http.Request) {
		var input SaveAgentpackInput
		if !network.ReadJSON(w, r, &input) {
			return
		}
		if !g.knownDirectory(r.Context(), input.Directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		value, err := library.Save(r.Context(), input)
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("PATCH /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Name string `json:"name"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		value, err := library.Store.Rename(r.PathValue("id"), input.Name)
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("DELETE /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		value, err := library.Store.DeleteAgentpack(r.PathValue("id"))
		libraryResponse(w, value, err)
	})
	g.registerLibraryDrafts(mux)
	mux.HandleFunc("GET /api/library/agentpacks/{id}/conflict", func(w http.ResponseWriter, r *http.Request) {
		value, err := library.Store.Conflict(r.PathValue("id"))
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("POST /api/library/agentpacks/{id}/resolve", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Heads   []string          `json:"heads"`
			Choices map[string]string `json:"choices"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		node, _ := os.Hostname()
		value, err := library.Store.Resolve(r.PathValue("id"), input.Heads, input.Choices, node)
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("POST /api/library/latest", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Owner string   `json:"owner"`
			Repo  string   `json:"repo"`
			Path  string   `json:"path"`
			Pins  []string `json:"pins"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		ctx, cancel := context.WithTimeout(r.Context(), 30*time.Second)
		defer cancel()
		value, err := github.LatestVersion(ctx, nil, input.Owner, input.Repo, input.Path, input.Pins)
		if err != nil {
			fail(w, r, err)
			return
		}
		network.WriteJSON(w, value)
	})
	mux.HandleFunc("GET /api/library/agentpacks/{id}/revisions/{revision}/restore-preview", func(w http.ResponseWriter, r *http.Request) {
		directory := r.URL.Query().Get("directory")
		if !g.knownDirectory(r.Context(), directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		value, err := library.Preview(r.Context(), r.PathValue("id"), r.PathValue("revision"), directory)
		libraryResponse(w, value, err)
	})
	mux.HandleFunc("POST /api/library/agentpacks/{id}/revisions/{revision}/restore", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Directory     string `json:"directory"`
			Restart       *bool  `json:"restart"`
			PreviewDigest string `json:"preview_digest"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		if !g.knownDirectory(r.Context(), input.Directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		err := library.Restore(r.Context(), r.PathValue("id"), r.PathValue("revision"), input.Directory, input.Restart == nil || *input.Restart, input.PreviewDigest)
		if errors.Is(err, registry.ErrPreviewChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		libraryResponse(w, map[string]bool{"restored": err == nil}, err)
	})
}

// agentpackWithRevisions is one library row with its revisions, returned by ?include=revisions.
type agentpackWithRevisions struct {
	Agentpack registry.Agentpack  `json:"agentpack"`
	Revisions []registry.Revision `json:"revisions"`
}

func agentpacksWithRevisions(store *registry.Store) ([]agentpackWithRevisions, error) {
	packs, err := store.ListAgentpacks()
	if err != nil {
		return nil, err
	}
	out := make([]agentpackWithRevisions, 0, len(packs))
	for _, pack := range packs {
		_, revisions, err := store.Get(pack.ID)
		if err != nil {
			return nil, err
		}
		out = append(out, agentpackWithRevisions{pack, revisions})
	}
	return out, nil
}

func bootstrapLibrary(library LibraryOptions) error {
	if library.Bootstrap != nil {
		return library.Bootstrap()
	}
	return nil
}

func libraryResponse(w http.ResponseWriter, value any, err error) {
	if errors.Is(err, registry.ErrNotFound) {
		http.Error(w, "library item not found", http.StatusNotFound)
		return
	}
	if err != nil {
		badRequest(w, err.Error())
		return
	}
	network.WriteJSON(w, value)
}
