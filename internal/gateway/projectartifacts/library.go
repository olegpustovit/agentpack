package projectartifacts

import (
	"context"
	"errors"
	"net/http"
	"os"
	"strings"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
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

type libraryRegistrar interface {
	HandleFunc(string, func(http.ResponseWriter, *http.Request))
}

type draftInspector func(context.Context, registry.Draft) (registry.DraftState, error)

type LibraryOptions struct {
	Store      *registry.Store
	Bootstrap  func() error
	Save       func(context.Context, SaveAgentpackInput) (SavedAgentpack, error)
	Preview    func(context.Context, string, string, string) (registry.DiffResult, error)
	Restore    func(context.Context, string, string, string, bool, string) error
	DraftState draftInspector
}

func (g *Service) RegisterLibrary(mux libraryRegistrar, library LibraryOptions) {
	if library.Store == nil {
		mux.HandleFunc("/api/library/", func(w http.ResponseWriter, _ *http.Request) {
			http.Error(w, "library unavailable", http.StatusServiceUnavailable)
		})
		return
	}
	mux.HandleFunc("GET /api/library/packages", func(w http.ResponseWriter, r *http.Request) {
		if err := bootstrapLibrary(library); err != nil {
			WriteLibraryResponse(w, nil, err)
			return
		}
		value, err := library.Store.ListPackages()
		WriteLibraryResponse(w, value, err)
	})
	mux.HandleFunc("GET /api/library/agentpacks", func(w http.ResponseWriter, r *http.Request) {
		if err := bootstrapLibrary(library); err != nil {
			WriteLibraryResponse(w, nil, err)
			return
		}
		if r.URL.Query().Get("include") == "revisions" {
			value, err := agentpacksWithRevisions(library.Store)
			WriteLibraryResponse(w, value, err)
			return
		}
		value, err := library.Store.ListAgentpacks()
		WriteLibraryResponse(w, value, err)
	})
	mux.HandleFunc("GET /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		pack, revisions, err := library.Store.Get(r.PathValue("id"))
		WriteLibraryResponse(w, agentpackWithRevisions{pack, revisions}, err)
	})
	mux.HandleFunc("POST /api/library/agentpacks", func(w http.ResponseWriter, r *http.Request) {
		var input SaveAgentpackInput
		if !network.ReadJSON(w, r, &input) {
			return
		}
		if !g.host.KnownDirectory(r.Context(), input.Directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		value, err := library.Save(r.Context(), input)
		WriteLibraryResponse(w, value, err)
	})
	mux.HandleFunc("PATCH /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		var input struct {
			Name string `json:"name"`
		}
		if !network.ReadJSON(w, r, &input) {
			return
		}
		value, err := library.Store.Rename(r.PathValue("id"), input.Name)
		WriteLibraryResponse(w, value, err)
	})
	mux.HandleFunc("DELETE /api/library/agentpacks/{id}", func(w http.ResponseWriter, r *http.Request) {
		value, err := library.Store.DeleteAgentpack(r.PathValue("id"))
		WriteLibraryResponse(w, value, err)
	})
	g.registerLibraryDrafts(mux, library.DraftState)
	mux.HandleFunc("GET /api/library/agentpacks/{id}/conflict", func(w http.ResponseWriter, r *http.Request) {
		value, err := library.Store.Conflict(r.PathValue("id"))
		WriteLibraryResponse(w, value, err)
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
		WriteLibraryResponse(w, value, err)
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
		value, err := registry.LatestPackageVersion(r.Context(), input.Owner, input.Repo, input.Path, input.Pins)
		if err != nil {
			g.host.Fail(w, r, err)
			return
		}
		network.WriteJSON(w, value)
	})
	mux.HandleFunc("GET /api/library/agentpacks/{id}/revisions/{revision}/restore-preview", func(w http.ResponseWriter, r *http.Request) {
		directory := r.URL.Query().Get("directory")
		if !g.host.KnownDirectory(r.Context(), directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		value, err := library.Preview(r.Context(), r.PathValue("id"), r.PathValue("revision"), directory)
		WriteLibraryResponse(w, value, err)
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
		if !g.host.KnownDirectory(r.Context(), input.Directory) {
			http.Error(w, "choose a recent folder from this node", http.StatusBadRequest)
			return
		}
		err := library.Restore(r.Context(), r.PathValue("id"), r.PathValue("revision"), input.Directory, input.Restart == nil || *input.Restart, input.PreviewDigest)
		if errors.Is(err, registry.ErrPreviewChanged) {
			http.Error(w, err.Error(), http.StatusConflict)
			return
		}
		WriteLibraryResponse(w, map[string]bool{"restored": err == nil}, err)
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

func WriteLibraryResponse(w http.ResponseWriter, value any, err error) {
	if errors.Is(err, registry.ErrNotFound) {
		http.Error(w, "library item not found", http.StatusNotFound)
		return
	}
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	network.WriteJSON(w, value)
}

// ApplyLibraryChanges materializes project packs before merging their replicated Library heads.
func (g *Service) ApplyLibraryChanges(ctx context.Context, tables map[string]bool) {
	if g.library == nil {
		return
	}
	for table := range tables {
		if !strings.HasPrefix(table, "registry_") {
			continue
		}
		g.ReconcileProjectPacks(ctx)
		err := g.library.MergeHeads()
		if err == nil {
			_, err = g.library.CollectGarbage()
		}
		if err != nil {
			_, event := obs.Start(ctx, "sync.pull", "merge library")
			event.Fail(err)
			event.End()
		}
		break
	}
	if tables["project_packs"] || tables["registry_heads"] || tables["registry_objects"] {
		g.ReconcileProjectPacks(ctx)
	}
}
