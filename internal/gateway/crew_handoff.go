package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"time"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

const crewHandoffPath = "/api/sync/crew/handoff"

func (g *Gateway) serveCrewHandoff(w http.ResponseWriter, r *http.Request) {
	peer, _ := r.Context().Value(replicaPeerKey{}).(string)
	actor, _ := session.ActorFrom(r.Context())
	if !g.peer(peer).Mesh || actor.ForwardedBrowser || actor.Agent != "" {
		http.Error(w, "mesh machine access required", http.StatusForbidden)
		return
	}
	var request state.CrewHandoffRequest
	if err := json.NewDecoder(io.LimitReader(r.Body, 1024)).Decode(&request); err != nil {
		badRequest(w, "invalid Crew handoff request")
		return
	}
	_, err := g.store.HandoffCrewAuthority(r.Context(), peer, request)
	if errors.Is(err, state.ErrCrewUnavailable) {
		obs.From(r.Context()).Fail(err)
		http.Error(w, "Crew handoff unavailable", http.StatusConflict)
		return
	}
	if err != nil {
		fail(w, r, err)
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

// A successful pull establishes protocol compatibility before either phase of the handoff.
func (g *Gateway) advanceCrewHandoff(ctx context.Context, client *http.Client, target *url.URL, peer string) bool {
	request, err := g.store.PendingCrewHandoff(ctx, peer)
	if err == nil && request.WriterEpoch == 0 {
		return false
	}
	ctx, event := obs.Start(ctx, "crew.handoff", "advance")
	defer event.End()
	if err == nil {
		ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
		defer cancel()
		body, _ := json.Marshal(request)
		var req *http.Request
		req, err = http.NewRequestWithContext(ctx, http.MethodPost, target.JoinPath(crewHandoffPath).String(), bytes.NewReader(body))
		if err == nil {
			req.Header.Set("traceparent", obs.TraceParent(ctx))
			var response *http.Response
			response, err = client.Do(req)
			if err == nil {
				response.Body.Close()
				if response.StatusCode == http.StatusNoContent {
					return true
				}
				err = fmt.Errorf("Crew handoff returned HTTP %d", response.StatusCode)
			}
		}
	}
	event.Fail(err)
	return false
}
