package mcp

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type CrewHost interface {
	CallCrewSessionTool(context.Context, session.Actor, session.CrewLink, string, json.RawMessage) (json.RawMessage, error)
}

type crewTurnHost interface {
	BindCrewSessionTurn(context.Context, session.Actor, session.CrewLink) (context.Context, crew.Binding, func(), error)
	ValidateCrewTurn(context.Context, crew.Binding) bool
}

func (m *Server) crewTools(server *mcp.Server, cat *catalog) {
	addCrewTool[crew.ProgressUpdate](m, server, cat, "report_progress", "Replace the live status in your Crew thread with a short phrase about what you are doing now. Update when the work changes.", mutating)
	addCrewTool[crew.PostUpdate](m, server, cat, "post_update", "Post a short message in your own voice to the Crew thread while your turn runs: acknowledge an owner follow-up and say what you understood, or report a milestone (new subtask, finding, blocker, change of direction). Not a timer: post when something real changed.", mutating)
	addCrewTool[crewRecall](m, server, cat, "recall", "Search room-visible active memories and thread history.", readOnly)
	addCrewTool[crewSaveSkill](m, server, cat, "save_skill", "Save a reusable procedure as one of your own skills.", mutating)
	addCrewTool[crewRemember](m, server, cat, "remember", "Save or propose a memory from this turn.", mutating)
	addCrewTool[crewForget](m, server, cat, "forget", "Ask the owner to forget a memory.", mutating)
	addCrewTool[crewAskOwner](m, server, cat, "ask_owner", "Ask the owner a question and end this turn.", mutating)
	addCrewTool[crewHandoff](m, server, cat, "handoff", "Transfer the next reply to another agent.", mutating)
	addCrewTool[crewAskAgent](m, server, cat, "ask_agent", "Request one bounded answer from another agent.", mutating)
	addCrewTool[crewStartBuild](m, server, cat, "start_build", "Request or start the coordinator Build for project work under the owner's Build policy. Use a project key from your Build scope; omit machine to use its most recent checkout. Send follow-ups to the existing Build.", mutating)
	addCrewTool[crew.CharterPatch](m, server, cat, "update_charter", "Update your own charter. Change a field only for a lasting request from the owner. Keep every part the owner didn't mention.", mutating)
}

func addCrewTool[In any](m *Server, server *mcp.Server, cat *catalog, name, description string, hints mcp.ToolAnnotations) {
	addTool(m, server, cat, name, description, hints,
		func(ctx context.Context, _ *mcp.CallToolRequest, in In) (*mcp.CallToolResult, json.RawMessage, error) {
			ctx, event := obs.Start(ctx, "mcp", "crew_tool")
			defer event.End()
			event.Set("tool", name)
			actor, _ := session.ActorFrom(ctx)
			host, hasHost := m.host.(CrewHost)
			if !hasHost || actor.Chat == "" {
				return nil, nil, errors.New("crew tool requires a linked chat")
			}
			info, err := session.StoredSession(ctx, m.store.Reader, actor.Chat)
			if err != nil || info.CrewLink == nil || !info.CanRead(actor) || (name == "report_progress" || name == "post_update") && !info.CrewLink.TurnChat {
				err := errors.New("crew tool requires a linked chat")
				event.Fail(err)
				return nil, nil, err
			}
			input, err := json.Marshal(in)
			if err != nil {
				return nil, nil, errors.New("invalid crew tool input")
			}
			output, err := host.CallCrewSessionTool(ctx, actor, *info.CrewLink, name, input)
			if err != nil {
				err = crewToolError(err)
				event.Fail(err)
				return nil, nil, err
			}
			if len(output) > mcpResultLimit || !json.Valid(output) {
				err := errors.New("invalid or oversized crew tool result")
				event.Fail(err)
				return nil, nil, err
			}
			return nil, output, nil
		})
}

// crewToolError maps host errors to fixed, actionable messages; host errors can contain private text.
func crewToolError(err error) error {
	switch {
	case errors.Is(err, crew.ErrCharterOwnerTrigger):
		return crew.ErrCharterOwnerTrigger
	case errors.Is(err, crew.ErrNoActiveTurn):
		return errors.New("no active Crew turn for this chat: Crew tools work only while the turn that called them is running")
	case errors.Is(err, state.ErrCrewNotFound):
		return errors.New("crew record not found")
	case errors.Is(err, state.ErrCrewBuildsOff):
		return errors.New("builds are set to Never for this agent; ask the owner to change Builds in the agent's settings")
	case errors.Is(err, state.ErrCrewBuildScope):
		return errors.New("that project or machine is excluded from this agent's Build scope; choose another from the Build scope or ask the owner")
	case errors.Is(err, state.ErrCrewNoCheckout):
		return errors.New("no available checkout of this project on an eligible machine; use a project key from the Build scope or ask the owner to open the project on a machine")
	case errors.Is(err, state.ErrCrewBusy):
		return errors.New("this agent already has the maximum number of active Builds; send follow-ups to the running Build")
	case errors.Is(err, state.ErrCrewInvalid):
		return errors.New("invalid Crew tool input")
	case errors.Is(err, state.ErrCrewThreadOffline):
		return errors.New("the Crew thread's gateway is unavailable")
	}
	return errors.New("crew tool failed")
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
