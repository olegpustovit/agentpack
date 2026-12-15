package gateway

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http"
	"path/filepath"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/acp"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

var _ crew.Host = (*Gateway)(nil)

func (g *Gateway) registerCrew(mux routeMux) {
	g.crewInit.Do(func() {
		g.crewService = crew.New(g.store, g, g.startCrewBuild).WithHome(g.options.Home)
		g.crewWakes = g.crewWakeScheduler()
	})
	g.crewService.Register(mux, g.crewWakes)
}

func (g *Gateway) CrewCaughtUp() bool { return g.stateCaughtUp(false) }

// promptMentions resolves the Crew agents a person's own prompt names with @Name. Agents' messages,
// Crew turn chats and other accounts get none: only the owner's words let a chat tell_agent.
func (g *Gateway) promptMentions(ctx context.Context, actor session.Actor, info session.SessionInfo, text string) []acp.PromptMention {
	owner := info.StartedBy
	if !strings.Contains(text, "@") || !actor.CanStartNewFolder() || network.PromptFromContext(ctx) != nil || owner == nil ||
		!owner.HasAccount() || !actor.SameAccount(*owner) || info.Transport != "acp" || info.CrewLink != nil {
		return nil
	}
	if isOwner, err := g.store.CrewOwner(ctx, actor.Incarnation); err != nil || !isOwner {
		return nil
	}
	agents, err := g.store.CrewAgents(ctx, actor.Incarnation)
	if err != nil {
		obs.From(ctx).Fail(err)
		return nil
	}
	agents = slices.DeleteFunc(agents, func(agent state.CrewAgent) bool { return agent.RetiredAt != 0 })
	names := make([]string, len(agents))
	for i, agent := range agents {
		names[i] = agent.Name
	}
	var out []acp.PromptMention
	for _, i := range runtimecrew.Mentioned(text, names) {
		out = append(out, acp.PromptMention{ID: agents[i].ID, Name: agents[i].Name})
	}
	return out
}

func (g *Gateway) ForwardCrew(w http.ResponseWriter, r *http.Request, node string) {
	// A request a peer already forwarded is never forwarded again. A chat a peer started
	// still reaches the thread owner from its own tools: only the transport decides.
	if callerOf(r.Context()) == callerPeer {
		(&crewForwardResponse{ResponseWriter: w}).WriteHeader(http.StatusServiceUnavailable)
		return
	}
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
	network.WriteJSON(w.ResponseWriter, map[string]string{"error": "thread_offline"})
}

func (w *crewForwardResponse) Write(data []byte) (int, error) {
	if w.unavailable {
		return len(data), nil
	}
	return w.ResponseWriter.Write(data)
}

func (g *Gateway) CallCrewSessionTool(ctx context.Context, actor session.Actor, link session.CrewLink, name string, in json.RawMessage) (json.RawMessage, error) {
	out, err := g.crewService.CallSessionTool(ctx, actor, link, name, in)
	if err != nil || name != "save_skill" {
		return out, err
	}
	ctx, event := obs.Start(ctx, "crew", "reload_skills")
	defer event.End()
	chats, reloadErr := session.QuerySessions(ctx, g.store.Reader, "SELECT "+session.SessionColumns+" FROM sessions WHERE node_id="+state.LocalNodeSQL+" AND directory=? AND transport='acp' AND ended_at=0 AND crew_link<>''"+sessionVisibilityFilter,
		crew.Workspace(g.options.Home, link.AgentID), actor.Incarnation)
	for _, chat := range chats {
		_, err := network.RestartWorkerWhenIdle(ctx, g.options.Home, chat.ID, rand.Text())
		reloadErr = errors.Join(reloadErr, err)
	}
	event.Fail(reloadErr)
	return out, nil
}

func (g *Gateway) BindCrewSessionTurn(ctx context.Context, actor session.Actor, link session.CrewLink) (context.Context, runtimecrew.Binding, func(), error) {
	return g.crewService.BindSessionTurn(ctx, actor, link)
}

func (g *Gateway) ValidateCrewTurn(ctx context.Context, binding runtimecrew.Binding) bool {
	return g.crewService.ValidateCrewTurn(ctx, binding)
}

// Recognize an owner's agent workspace before it has launched its first chat.
func (g *Gateway) knownCrewWorkspace(ctx context.Context, directory string) bool {
	id := filepath.Base(directory)
	if directory != crew.Workspace(g.options.Home, id) {
		return false
	}
	actor, _ := session.ActorFrom(ctx)
	owner, err := g.store.CrewOwner(ctx, actor.Incarnation)
	if err != nil || !owner {
		return false
	}
	agent, err := g.store.CrewAgent(ctx, actor.Incarnation, id)
	return err == nil && agent.RetiredAt == 0
}
