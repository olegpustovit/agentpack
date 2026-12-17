// Package projectartifacts owns project applications, pack transactions, and Library artifact inventory.
package projectartifacts

import (
	"context"
	"net/http"
	"net/url"
	"sync"

	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/registry"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Host supplies gateway account policy, checkout access, and mesh routing.
type Host struct {
	StartableDirectory func(context.Context, session.Actor, string) bool
	AppLifecycle       *sync.Mutex
	AppSecret          func(context.Context, string, string, string) (native.MCPEnvironment, bool)
	AppGitIdentity     func(context.Context, string, string) (state.GitIdentityDelivery, error)
	AppConfigChanged   func()

	IsMCP         func(context.Context) bool
	KnownWorktree func(context.Context, string) bool

	WithinCheckout func(string, string) bool

	KnownDirectory func(context.Context, string) bool
	Install        func(context.Context, string, string, bool, string) error

	IsOwner            func(context.Context) (bool, error)
	KnownCheckout      func(context.Context, string) bool
	NodeID             func(context.Context) (string, error)
	TailnetTarget      func(context.Context, string) (*url.URL, error)
	StandaloneCheckout func(context.Context, string) bool

	ProjectsChanged func()

	Fail func(http.ResponseWriter, *http.Request, error)
}

type Service struct {
	home    string
	store   *state.Store
	library *registry.Store
	host    Host
}

func New(home string, store *state.Store, library *registry.Store, host Host) *Service {
	if host.NodeID == nil {
		host.NodeID = store.NodeID
	}
	return &Service{home: home, store: store, library: library, host: host}
}

func (g *Service) Register(mux interface {
	HandleFunc(string, func(http.ResponseWriter, *http.Request))
}) {
	g.registerProjectApps(mux)
	mux.HandleFunc("POST /api/projects/pack", g.serveProjectPack)
	mux.HandleFunc("POST /api/packages", g.serveInstallPackage)
	mux.HandleFunc("GET /api/projects/artifacts", g.serveProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/extract", g.serveExtractProjectArtifacts)
	mux.HandleFunc("POST /api/projects/artifacts/put-back", g.servePutBackProjectArtifacts)
	mux.HandleFunc("GET /api/library/catalog", g.servePackageCatalog)
	mux.HandleFunc("POST /api/library/packages", g.serveSaveProjectPackage)
	mux.HandleFunc("DELETE /api/library/packages/{id}", g.serveDeleteSavedPackage)
}
