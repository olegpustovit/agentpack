package gateway

import (
	"context"
	"errors"
	"net/http"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

var _ crew.Host = (*Gateway)(nil)
var _ mcp.CrewHost = (*crew.Service)(nil)

func (g *Gateway) registerCrew(mux routeMux) {
	g.crewInit.Do(func() {
		g.crewService = crew.New(g.store, g, g.startCrewBuild)
		g.crewWakes = g.crewWakeScheduler()
	})
	g.crewService.Register(mux, g.crewWakes)
}

func (g *Gateway) CrewNode(ctx context.Context) (string, error) { return g.nodeID(ctx) }
func (g *Gateway) CrewCaughtUp() bool                           { return g.caughtUp() }

func (g *Gateway) RunCrewTurn(ctx context.Context, agent state.CrewAgent, admit func(context.Context, string, string) (string, error), binding runtimecrew.Binding) (runtimecrew.Result, error) {
	if g.mcp == nil {
		return runtimecrew.Result{}, errors.New("crew runtime is not provisioned")
	}
	name, runtime, err := g.crewTurnRuntime(ctx, agent.Harness, binding)
	if err != nil {
		return runtimecrew.Result{}, err
	}
	access, revoke, err := g.mcp.OpenCrewTurn(ctx, binding, g.crewService)
	if err != nil {
		return runtimecrew.Result{}, err
	}
	defer revoke()
	return network.RunCrewTurn(ctx, g.options.Home, name, agent.Model, func(ctx context.Context, model string) ([]sdkacp.ContentBlock, error) {
		prompt, err := admit(ctx, name, model)
		if err != nil {
			return nil, err
		}
		return []sdkacp.ContentBlock{sdkacp.TextBlock(prompt)}, nil
	}, binding, access, runtime)
}

var errCrewSignedOut = errors.New("crew harness is not signed in")

func (g *Gateway) crewTurnRuntime(ctx context.Context, name string, binding runtimecrew.Binding) (string, network.CrewRuntime, error) {
	names := []string{name}
	if name == "" {
		names = []string{"claude", "codex"}
	}
	for _, candidate := range names {
		if !runtimecrew.Supported(candidate) {
			continue
		}
		if provision := g.options.CrewRuntime; provision != nil {
			runtime, err := provision(ctx, binding)
			return candidate, runtime, err
		}
		runtime, err := g.crewRuntime(ctx, candidate, binding)
		if name != "" || !errors.Is(err, errCrewSignedOut) {
			return candidate, runtime, err
		}
	}
	return "", network.CrewRuntime{}, errors.New("no supported crew harness is signed in")
}

// crewRuntime lends the mesh-wide harness sign-in only to the enabled owner: agent sign-ins are
// machine-wide, not per account. An empty shared row is a web UI sign-out and is honored.
func (g *Gateway) crewRuntime(ctx context.Context, name string, binding runtimecrew.Binding) (network.CrewRuntime, error) {
	owner, err := g.store.CrewOwner(ctx, binding.AccountID)
	if err != nil {
		return network.CrewRuntime{}, err
	}
	if !owner {
		return network.CrewRuntime{}, errors.New("crew turns use the owner's harness sign-in")
	}
	target, err := network.HarnessTarget(name)
	if err != nil {
		return network.CrewRuntime{}, err
	}
	entry, err := registry.ByTarget(target)
	if err != nil || entry.ProvisionCrew == nil || entry.Login == nil || entry.Login.Credential == nil {
		return network.CrewRuntime{}, errors.New("crew harness provisioning unavailable")
	}
	path := entry.Login.Credential()
	shared, err := g.sharedAgentCredential(ctx, agentCredentialKey(entry, path))
	if err != nil {
		return network.CrewRuntime{}, err
	}
	data := shared.Data
	if shared.Rev == 0 && shared.Modified == 0 {
		if data, _, err = readAgentCredential(path); err != nil {
			return network.CrewRuntime{}, err
		}
	}
	if len(data) == 0 || entry.Login.ValidCredential != nil && !entry.Login.ValidCredential(data) {
		return network.CrewRuntime{}, errCrewSignedOut
	}
	if entry.Login.FreshnessExpires && entry.Login.Freshness != nil {
		if expires := entry.Login.Freshness(data); !expires.IsZero() && !expires.After(time.Now()) {
			return network.CrewRuntime{}, errCrewSignedOut
		}
	}
	return network.NewCrewRuntime(func() (harness.CrewProvision, error) {
		return entry.ProvisionCrew(ctx, data)
	})
}

func (g *Gateway) ForwardCrew(w http.ResponseWriter, r *http.Request, node string) {
	g.tailnet.Proxy(&crewForwardResponse{ResponseWriter: w}, r, g.store, g, node)
}

type crewForwardResponse struct {
	http.ResponseWriter
	unavailable bool
}

func (w *crewForwardResponse) WriteHeader(status int) {
	if status != http.StatusBadGateway && status != http.StatusServiceUnavailable && status != http.StatusGatewayTimeout {
		w.ResponseWriter.WriteHeader(status)
		return
	}
	w.unavailable = true
	w.Header().Del("Content-Length")
	w.Header().Del("Content-Encoding")
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("Content-Type", "application/json")
	w.ResponseWriter.WriteHeader(http.StatusServiceUnavailable)
	network.WriteJSON(w.ResponseWriter, map[string]string{"error": "main_unavailable"})
}

func (w *crewForwardResponse) Write(data []byte) (int, error) {
	if w.unavailable {
		return len(data), nil
	}
	return w.ResponseWriter.Write(data)
}
