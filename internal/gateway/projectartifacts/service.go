// Package projectartifacts owns project artifact inventory and Library transactions.
package projectartifacts

import (
	"context"
	"io"
	"net/http"
	"net/url"
	"strings"
	"sync"

	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Host supplies gateway account policy, checkout and folded-pack operations, and mesh routing.
type Host struct {
	AppLifecycle     *sync.Mutex
	AppSecret        func(context.Context, string, string, string) (string, bool)
	AppConfigChanged func()
	IdentifyProject  func(context.Context, string) (key, checkout, definition string, err error)
	IsLinkedCheckout func(context.Context, string) bool
	IsMCP            func(context.Context) bool
	KnownWorktree    func(context.Context, string) bool
	PromotePack      func(context.Context, string, string) error
	WithinCheckout   func(string, string) bool

	KnownDirectory     func(context.Context, string) bool
	Install            func(context.Context, string, string, bool, string) error
	ReloadError        error
	IsOwner            func(context.Context) (bool, error)
	KnownCheckout      func(context.Context, string) bool
	NodeID             func(context.Context) (string, error)
	TailnetTarget      func(context.Context, string) (*url.URL, error)
	StandaloneCheckout func(context.Context, string) bool
	PackIdentity       func(context.Context, string) (string, error)
	PackCheckouts      func(context.Context, string, string) []string
	FoldedParent       func(root, id string) (parent string, clean bool, err error)
	PublishFolded      func(context.Context, state.ProjectPack, string, string, string) error
	ReloadPack         func(context.Context, ...string) error
	ProjectsChanged    func()
	Git                func(context.Context, string, []string, io.Reader, ...string) (string, error)
	Fail               func(http.ResponseWriter, *http.Request, error)
}

type Service struct {
	home    string
	store   *state.Store
	library *registry.Store
	host    Host
}

func New(home string, store *state.Store, library *registry.Store, host Host) *Service {
	return &Service{home: home, store: store, library: library, host: host}
}

func (g *Service) Register(mux interface {
	HandleFunc(string, func(http.ResponseWriter, *http.Request))
}) {
	g.registerProjectApps(mux)
	mux.HandleFunc("POST /api/packages", g.serveInstallPackage)
	mux.HandleFunc("GET /api/projects/artifacts", g.serveProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/extract", g.serveExtractProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/put-back", g.servePutBackProjectArtifacts)
	mux.HandleFunc("GET /api/library/catalog", g.servePackageCatalog)
	mux.HandleFunc("POST /api/library/packages", g.serveSaveProjectPackage)
	mux.HandleFunc("DELETE /api/library/packages/{id}", g.serveDeleteSavedPackage)
}

func (g *Service) gitLine(ctx context.Context, dir string, args ...string) (string, error) {
	out, err := g.host.Git(ctx, dir, nil, nil, args...)
	return strings.TrimSpace(out), err
}
