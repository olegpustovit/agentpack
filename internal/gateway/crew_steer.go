package gateway

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// SteerCrewBuild sends an owner follow-up into the coordinator Build as its owner, on whichever machine runs it.
// The queue ID makes a retried delivery land once; the result is only what the Build's chat reported back.
func (g *Gateway) SteerCrewBuild(ctx context.Context, account string, build state.CrewBuild, queueID, text string) state.CrewSteer {
	out := state.CrewSteer{SessionID: build.SessionID, Title: build.Title, Status: "failed"}
	actor := session.Actor{Kind: "mcp", Account: true, Incarnation: account, Node: session.LocalHostname()}
	if err := g.store.Reader.QueryRowContext(ctx, "SELECT email FROM users WHERE incarnation=? AND disabled=0", account).Scan(&actor.User); err != nil {
		out.Error = "the owner account is unavailable"
		return out
	}
	node := build.Machine
	if local, err := g.nodeID(ctx); err == nil && local == node {
		node = ""
	}
	ctx, cancel := context.WithTimeout(session.WithActor(ctx, actor), 20*time.Second)
	defer cancel()
	body, _ := json.Marshal(map[string]any{"text": text, "steer": true})
	r, err := http.NewRequestWithContext(ctx, http.MethodPost, "/api/sessions/"+url.PathEscape(build.SessionID)+"/conversation/prompt", bytes.NewReader(body))
	if err != nil {
		out.Error = err.Error()
		return out
	}
	r.Header.Set("Content-Type", "application/json")
	r.Header.Set("Idempotency-Key", queueID)
	w := httptest.NewRecorder()
	g.ServeAPI(w, r, node)
	var result struct {
		Accepted  bool
		Queued    string
		Delivered bool
	}
	if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &result) != nil || !result.Accepted {
		out.Error = strings.TrimSpace(network.CmpOr(strings.ToValidUTF8(w.Body.String()[:min(w.Body.Len(), 200)], ""), http.StatusText(w.Code)))
		return out
	}
	out.Status = "queued"
	if result.Queued == "" || result.Delivered {
		out.Status = "steered"
	}
	return out
}
