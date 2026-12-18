package gateway

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/gateway/mcp"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type crewHost struct {
	*Gateway
	crew.ChatRuntime
}

var _ crew.Host = crewHost{}

func (g *Gateway) crewRuntime() crew.ChatRuntime {
	return crew.ChatRuntime{
		Store: g.store, Home: g.options.Home, StartTimeout: sessionStartTimeout, PollInterval: g.options.CrewPollInterval,
		Start: func(ctx context.Context, actor session.Actor, info session.SessionInfo) (session.SessionInfo, error) {
			tools := true
			if err := g.applyAgentDefaults(ctx, &info, &tools); err != nil {
				return info, err
			}
			info.CodeMode, info.ReplaceShell = true, true
			return g.startSession(ctx, actor, info, "")
		},
		Resume: g.resumeSession, WorkerRecord: g.workerRecord,
		SupportsCodeMode: network.SupportsCodeMode,
		MachineNames: func(ctx context.Context) (string, string) {
			self := g.selfIdentity(ctx)
			return self.displayName(), self.DNS
		},
	}
}

func (g *Gateway) registerCrew(mux routeMux) {
	g.crewInit.Do(func() {
		g.crewService = crew.New(g.store, crewHost{g, g.crewRuntime()}, g.startCrewBuild).WithHome(g.options.Home)
		g.crewService.PollInterval = g.options.CrewPollInterval
		g.crewWakes = g.crewWakeScheduler()
	})
	g.crewService.Register(mux, g.crewWakes)
}

func (g *Gateway) CrewCaughtUp() bool { return g.stateCaughtUp(false) }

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

func (g *Gateway) CrewTurns() mcp.CrewTurns {
	if g.crewService == nil {
		return nil
	}
	return g.crewService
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
