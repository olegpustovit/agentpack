package gateway

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const crewBuildStartPath = "/api/mesh/crew-builds"

func (g *Gateway) startCrewBuild(ctx context.Context, account string, build state.CrewBuild) error {
	local, err := g.nodeID(ctx)
	if err != nil {
		return err
	}
	thread, err := g.store.CrewThread(ctx, account, build.ThreadID)
	if err != nil {
		return err
	}
	if thread.NodeID != local {
		return state.ErrCrewThreadOffline
	}
	actor := session.Actor{Kind: "mcp", Account: true, Incarnation: account}
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND disabled=0", account).Scan(&actor.User); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return crew.ErrBuildRejected
		}
		return err
	}
	if build.Machine == local {
		return g.claimCrewBuild(ctx, actor, build)
	}
	target, err := g.tailnet.Target(ctx, g.store, build.Machine)
	if err != nil {
		return err
	}
	body, err := json.Marshal(build)
	if err != nil {
		return err
	}
	// Use the ordinary authenticated mesh transport and consume only its status.
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, target.JoinPath(crewBuildStartPath).String(), bytes.NewReader(body))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Agentpack-User", actor.User)
	req.Header.Set("X-Agentpack-Incarnation", actor.Incarnation)
	if trace := obs.TraceParent(ctx); trace != "" {
		req.Header.Set("traceparent", trace)
	}
	response, err := g.RequestTransport(req.Method, req.URL.Path).RoundTrip(req)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	switch response.StatusCode {
	case http.StatusNoContent:
		return nil
	case http.StatusUnprocessableEntity:
		return crew.ErrBuildRejected
	default:
		return errors.New("build target did not confirm the launch")
	}
}

func (g *Gateway) serveCrewBuildStart(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	actor, ok := session.ActorFrom(ctx)
	if !ok || !actor.Account || actor.Incarnation == "" || actor.StableNodeID == "" {
		if event := obs.From(ctx); event != nil {
			event.Fail(errors.New("crew_build_actor_unbound"))
		}
		http.Error(w, "crew build account unavailable", http.StatusForbidden)
		return
	}
	owner, err := g.store.CrewOwner(ctx, actor.Incarnation)
	if err != nil {
		fail(w, r, errors.New("crew_build_account_read_failed"))
		return
	}
	if !owner {
		if event := obs.From(ctx); event != nil {
			event.Fail(state.ErrCrewNotFound)
		}
		http.NotFound(w, r)
		return
	}
	var build state.CrewBuild
	if !network.ReadJSONLimit(w, r, &build, 64<<10) {
		return
	}
	thread, err := g.store.CrewThread(ctx, actor.Incarnation, build.ThreadID)
	if errors.Is(err, state.ErrCrewNotFound) || err == nil && thread.NodeID != actor.StableNodeID {
		if event := obs.From(ctx); event != nil {
			event.Fail(state.ErrCrewThreadOffline)
		}
		http.Error(w, "crew thread owner unavailable", http.StatusServiceUnavailable)
		return
	}
	if err != nil {
		fail(w, r, errors.New("crew_build_thread_read_failed"))
		return
	}
	actor = session.Actor{Kind: "mcp", Account: true, User: actor.User, Incarnation: actor.Incarnation}
	if err := g.claimCrewBuild(ctx, actor, build); err != nil {
		if errors.Is(err, crew.ErrBuildRejected) {
			if event := obs.From(ctx); event != nil {
				event.Fail(crew.ErrBuildRejected)
			}
			http.Error(w, "build start refused", http.StatusUnprocessableEntity)
			return
		}
		fail(w, r, errors.New("build claim unavailable"))
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func (g *Gateway) claimCrewBuild(ctx context.Context, actor session.Actor, build state.CrewBuild) error {
	node, err := g.nodeID(ctx)
	if err != nil {
		return err
	}
	if build.Machine != node || actor.Incarnation == "" || clientSessionToken(build.SessionID) == "" || build.ThreadID == "" || build.AgentID == "" || build.ProjectKey == "" || strings.TrimSpace(build.Objective) == "" || strings.TrimSpace(build.DoneWhen) == "" {
		return crew.ErrBuildRejected
	}
	link := session.CrewLink{ThreadID: build.ThreadID, AgentID: build.AgentID}
	existing, err := session.StoredSession(ctx, g.store.Reader, build.SessionID)
	if err == nil {
		if existing.CrewLink != nil && *existing.CrewLink == link && existing.CanRead(actor) {
			return nil
		}
		return crew.ErrBuildRejected
	}
	if !errors.Is(err, session.ErrSessionNotFound) {
		return err
	}
	rows, err := g.store.Reader.QueryContext(ctx, `SELECT directory FROM sessions WHERE node_id=`+state.LocalNodeSQL+`
 AND hidden=0 AND project_key=? AND transport<>'shell' GROUP BY directory ORDER BY max(last_used) DESC,directory`, build.ProjectKey)
	if err != nil {
		return err
	}
	var directories []string
	for rows.Next() {
		var directory string
		if err := rows.Scan(&directory); err != nil {
			rows.Close()
			return err
		}
		directories = append(directories, directory)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return err
	}
	git, _ := paths.LookPathForBackground("git")
	for _, directory := range directories {
		if !g.knownDirectory(ctx, directory) || network.ProjectKey(ctx, git, node, directory) != build.ProjectKey {
			continue
		}
		harness := build.Harness
		if harness == "" {
			harness = "claude"
		}
		prompt := "Project: " + build.ProjectKey + "\n\nObjective: " + build.Objective + "\n\nDone when: " + build.DoneWhen
		if build.Verify != "" {
			prompt += "\n\nVerify: " + build.Verify
		}
		prompt += "\n\nYou are the coordinator for this Agentpack Build. If parallel work helps, start Agentpack helpers with run_helper. " +
			"Wait for their replies (answers in execute, or wait and tasks) and verify the combined work before giving your final result. Handle follow-ups in this Build."
		_, err := g.claimChatStart(ctx, actor, chatStartRequest{
			ID: build.SessionID, Directory: directory, Harness: harness, Transport: "acp", FirstMessage: prompt, crewLink: &link, crewProjectKey: build.ProjectKey,
		})
		return err
	}
	return crew.ErrBuildRejected
}
