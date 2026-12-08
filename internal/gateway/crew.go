package gateway

import (
	"context"
	"errors"
	"net/http"
	"path/filepath"

	sdkacp "github.com/coder/acp-go-sdk"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

var _ crew.Host = (*Gateway)(nil)
var _ mcp.CrewHost = (*crew.Service)(nil)

func (g *Gateway) registerCrew(mux routeMux) {
	g.crewInit.Do(func() {
		g.crewService = crew.New(g.store, g, crew.Builds{Store: g.store, Start: g.startCrewBuild})
		g.crewWakes = g.crewWakeScheduler()
	})
	g.crewService.Register(mux, g.crewWakes)
}

func (g *Gateway) CrewNode(ctx context.Context) (string, error) { return g.nodeID(ctx) }
func (g *Gateway) CrewCaughtUp() bool                           { return g.caughtUp() }

func (g *Gateway) RunCrewTurn(ctx context.Context, agent state.CrewAgent, prompt string, binding runtimecrew.Binding) (runtimecrew.Result, error) {
	if g.mcp == nil {
		return runtimecrew.Result{}, errors.New("crew runtime is not provisioned")
	}
	provision := g.options.CrewRuntime
	if provision == nil {
		provision = g.crewRuntime
	}
	runtime, err := provision(ctx, binding)
	if err != nil {
		return runtimecrew.Result{}, err
	}
	access, revoke, err := g.mcp.OpenCrewTurn(ctx, binding, g.crewService)
	if err != nil {
		return runtimecrew.Result{}, err
	}
	defer revoke()
	return network.RunCrewTurn(ctx, g.options.Home, agent.Harness, agent.Model, []sdkacp.ContentBlock{sdkacp.TextBlock(prompt)}, binding, access, runtime)
}

// crewRuntime lends the mesh-wide Claude sign-in only to the enabled owner: agent sign-ins are
// machine-wide, not per account. An empty shared row is a web UI sign-out and is honored.
func (g *Gateway) crewRuntime(ctx context.Context, binding runtimecrew.Binding) (network.CrewRuntime, error) {
	var owner int
	err := g.store.Reader.QueryRowContext(ctx, "SELECT COUNT(*) FROM users WHERE incarnation=? AND role='owner' AND disabled=0", binding.AccountID).Scan(&owner)
	if err != nil {
		return network.CrewRuntime{}, err
	}
	if owner == 0 {
		return network.CrewRuntime{}, errors.New("crew turns use the owner's Claude sign-in")
	}
	path := claude.CredentialFile()
	shared, err := g.sharedAgentCredential(ctx, string(harness.Claude)+"/"+filepath.Base(path))
	if err != nil {
		return network.CrewRuntime{}, err
	}
	data := shared.Data
	if shared.Rev == 0 && shared.Modified == 0 {
		if data, _, err = readAgentCredential(path); err != nil {
			return network.CrewRuntime{}, err
		}
	}
	if len(data) == 0 {
		return network.CrewRuntime{}, errors.New("claude is not signed in")
	}
	return network.NewCrewRuntime(ctx, data)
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
