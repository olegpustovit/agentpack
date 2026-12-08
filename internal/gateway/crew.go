package gateway

import (
	"context"
	"errors"
	"net/http"

	sdkacp "github.com/coder/acp-go-sdk"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/mcp"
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
	if g.options.CrewRuntime == nil || g.mcp == nil {
		return runtimecrew.Result{}, errors.New("crew runtime is not provisioned")
	}
	runtime, err := g.options.CrewRuntime(ctx, binding)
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
