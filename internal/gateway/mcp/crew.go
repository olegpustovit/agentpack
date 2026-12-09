package mcp

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"strings"
	"sync/atomic"

	"github.com/felixge/httpsnoop"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
)

const crewRequestLimit = 128 << 10

type CrewHost interface {
	// ValidateCrewTurn checks that this incarnation and attempt still hold authority and membership.
	ValidateCrewTurn(context.Context, crew.Binding) bool
	// CallCrewTool rechecks authorization under the same transaction that applies the tool's effect.
	// Dispatch must also apply the tool-specific scope, chain, grants, budget and replay rules.
	CallCrewTool(context.Context, crew.Binding, string, json.RawMessage) (json.RawMessage, error)
}

type crewGrant struct {
	binding crew.Binding
	host    CrewHost
	ctx     context.Context
	revoked atomic.Bool
}

type crewGrantKey struct{}

func crewBearer(r *http.Request) bool {
	return strings.HasPrefix(r.Header.Get("Authorization"), "Bearer "+crew.TokenPrefix)
}

// OpenCrewTurn admits one attempt and returns its scoped MCP access and revoker. The dispatcher
// revokes on Stop and on every exit. Grants vanish with the gateway process.
func (m *Server) OpenCrewTurn(ctx context.Context, binding crew.Binding, host CrewHost) (crew.Access, func(), error) {
	if ctx.Err() != nil || m.loopback == "" || !binding.Valid() || host == nil || !host.ValidateCrewTurn(ctx, binding) {
		return crew.Access{}, nil, errors.New("crew tool access refused")
	}
	token := crew.TokenPrefix + rand.Text()
	key := sha256.Sum256([]byte(token))
	ctx, cancel := context.WithCancel(ctx)
	grant := &crewGrant{binding: binding, host: host, ctx: ctx}
	m.crewGrants.Store(key, grant)
	revoke := func() {
		grant.revoked.Store(true)
		cancel()
		m.crewGrants.Delete(key)
	}
	stop := context.AfterFunc(ctx, revoke)
	return crew.Access{Binding: binding, URL: m.loopback + crew.MCPPath, Token: token}, func() { stop(); revoke() }, nil
}

func (m *Server) serveCrew(w http.ResponseWriter, r *http.Request, stream http.Handler) {
	ctx, event := obs.Start(r.Context(), "mcp", "crew_ingress")
	defer event.End()
	refuse := func(status int, wireCode, reason string) {
		event.Status = status
		event.Fail(errors.New(reason))
		oauthError(w, status, wireCode)
	}
	remote, _, _ := net.SplitHostPort(r.RemoteAddr)
	authorization := r.Header.Get("Authorization")
	if r.URL.Path != crew.MCPPath || r.URL.RawQuery != "" || !crewBearer(r) || !net.ParseIP(remote).IsLoopback() ||
		r.Header.Get("Forwarded") != "" || r.Header.Get("X-Forwarded-For") != "" || r.Header.Get("X-Forwarded-Host") != "" ||
		r.Header.Get("X-Forwarded-Proto") != "" || r.Header.Get("Origin") != "" {
		refuse(http.StatusUnauthorized, "invalid_token", "crew_ingress_refused")
		return
	}
	token := strings.TrimPrefix(authorization, "Bearer ")
	found, ok := m.crewGrants.Load(sha256.Sum256([]byte(token)))
	if !ok {
		refuse(http.StatusUnauthorized, "invalid_token", "crew_grant_missing")
		return
	}
	grant := found.(*crewGrant)
	if grant.revoked.Load() || grant.ctx.Err() != nil {
		refuse(http.StatusUnauthorized, "invalid_token", "crew_grant_revoked")
		return
	}
	if !grant.host.ValidateCrewTurn(ctx, grant.binding) {
		refuse(http.StatusUnauthorized, "invalid_token", "crew_binding_invalid")
		return
	}
	if r.ContentLength > crewRequestLimit {
		refuse(http.StatusRequestEntityTooLarge, "request_too_large", "crew_body_too_large")
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, crewRequestLimit)
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	stop := context.AfterFunc(grant.ctx, cancel)
	defer stop()
	metrics := httpsnoop.CaptureMetrics(stream, w, r.WithContext(context.WithValue(ctx, crewGrantKey{}, grant)))
	event.Status = metrics.Code
	if metrics.Code >= 400 {
		event.Fail(errors.New("crew_sdk_http_refused"))
	}
}

func newCrewStream() http.Handler {
	server := mcp.NewServer(&mcp.Implementation{Name: "agentpack-crew", Version: "1"}, nil)
	addCrewTool[crewRecall](server, "recall", "Search room-visible active memories and past messages of your threads.", readOnly)
	addCrewTool[crewRemember](server, "remember", "Save or propose a memory from this turn.", mutating)
	addCrewTool[crewSaveSkill](server, "save_skill", "Save a reusable procedure you learned as one of your own skills, staged into your later turns.", mutating)
	addCrewTool[crewForget](server, "forget", "Ask the owner to forget a memory.", mutating)
	addCrewTool[crewAskOwner](server, "ask_owner", "Ask the owner a question and end this turn.", mutating)
	addCrewTool[crewHandoff](server, "handoff", "Transfer the next reply to another agent.", mutating)
	addCrewTool[crewAskAgent](server, "ask_agent", "Request one bounded answer from another agent.", mutating)
	addCrewTool[crewStartBuild](server, "start_build", "Request or start a build under the owner's grant.", mutating)
	addCrewTool[crew.CharterPatch](server, "update_charter", "Update your own charter. Change a field only for a lasting request from the owner. Keep every part the owner didn't mention.", mutating)
	server.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			result, err := next(ctx, method, req)
			if err != nil {
				obs.From(ctx).Fail(errors.New("crew_sdk_rpc_refused"))
			} else if call, ok := result.(*mcp.CallToolResult); ok && call != nil && call.IsError {
				obs.From(ctx).Fail(errors.New("crew_sdk_tool_refused"))
			}
			return result, err
		}
	})
	return mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return server },
		&mcp.StreamableHTTPOptions{Stateless: true, JSONResponse: true, Logger: slog.New(slog.DiscardHandler)})
}

func addCrewTool[In any](server *mcp.Server, name, description string, hints mcp.ToolAnnotations) {
	mcp.AddTool(server, &mcp.Tool{Name: name, Description: description, Annotations: &hints, InputSchema: schemaFor[In]()},
		func(ctx context.Context, _ *mcp.CallToolRequest, in In) (*mcp.CallToolResult, any, error) {
			ctx, event := obs.Start(ctx, "mcp", "crew_tool")
			defer event.End()
			event.Set("tool", name)
			grant, _ := ctx.Value(crewGrantKey{}).(*crewGrant)
			if grant == nil || grant.revoked.Load() || grant.ctx.Err() != nil {
				err := errors.New("crew tool access revoked")
				event.Fail(err)
				return toolError(err), nil, nil
			}
			event.Set("turn_id", grant.binding.TurnID)
			event.Set("attempt", grant.binding.Attempt)
			input, err := json.Marshal(in)
			if err != nil {
				err = errors.New("invalid crew tool input")
				event.Fail(err)
				return toolError(err), nil, nil
			}
			output, err := grant.host.CallCrewTool(ctx, grant.binding, name, input)
			if err != nil {
				// Host errors can contain private text. Keep diagnostics content-free.
				if errors.Is(err, crew.ErrCharterOwnerTrigger) {
					err = crew.ErrCharterOwnerTrigger
				} else {
					err = errors.New("crew tool refused or unavailable")
				}
				event.Fail(err)
				return toolError(err), nil, nil
			}
			if len(output) > mcpResultLimit || !json.Valid(output) {
				err = errors.New("invalid or oversized crew tool result")
				event.Fail(err)
				return toolError(err), nil, nil
			}
			result := &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: string(output)}}}
			if encoded, _ := json.Marshal(result); len(encoded) > mcpResultLimit {
				err = errors.New("oversized crew tool result")
				event.Fail(err)
				return toolError(err), nil, nil
			}
			return result, nil, nil
		})
}

type crewRecall struct {
	Query string `json:"query"`
	Scope string `json:"scope,omitempty"`
}

type crewSaveSkill struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Body        string `json:"body"`
}

type crewRemember struct {
	Text     string `json:"text"`
	Kind     string `json:"kind"`
	Scope    string `json:"scope"`
	Replaces string `json:"replaces,omitempty"`
}

type crewForget struct {
	ID     string `json:"id"`
	Reason string `json:"reason"`
}

type crewAskOwner struct {
	Question string   `json:"question"`
	Options  []string `json:"options,omitempty"`
}

type crewHandoff struct {
	To        string `json:"to"`
	Objective string `json:"objective"`
	DoneWhen  string `json:"done_when"`
}

type crewAskAgent struct {
	To       string `json:"to"`
	Question string `json:"question"`
}

type crewStartBuild struct {
	ProjectKey string `json:"project_key"`
	Machine    string `json:"machine,omitempty"`
	Objective  string `json:"objective"`
	DoneWhen   string `json:"done_when"`
	Verify     string `json:"verify,omitempty"`
}
