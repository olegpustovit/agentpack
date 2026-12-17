package mcp

import (
	"cmp"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"slices"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type CrewHost interface {
	CallCrewSessionTool(context.Context, session.Actor, session.CrewLink, string, json.RawMessage) (json.RawMessage, error)
}

// CrewTurns supplies the lifetime and validation of a linked chat turn.
type CrewTurns interface {
	BindSessionTurn(context.Context, session.Actor, session.CrewLink) (context.Context, crew.Binding, func(), error)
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

// tellAgentTool lets an ordinary chat pass a message to a Crew agent its person named with @Name.
// Crew turn chats have ask_agent and handoff instead, so they never get it.
func (m *Server) tellAgentTool(server *mcp.Server, cat *catalog) {
	addTool(m, server, cat, "tell_agent", "Post a message to a Crew agent the person named with @Name in this chat, in that agent's Crew thread, as the person. Write the whole message: the agent cannot see this chat (a link to it is added). Returns the thread and whether the post was sent or queued for delivery.", mutating, func(ctx context.Context, _ *mcp.CallToolRequest, in crew.TellAgentInput) (*mcp.CallToolResult, toldAgent, error) {
		out, err := m.tellAgent(ctx, in.Agent, in.Text)
		return nil, out, err
	})
}

type toldAgent struct {
	Agent   string `json:"agent"`
	Thread  string `json:"thread_id"`
	Link    string `json:"link"`
	Status  string `json:"status"`
	Seq     int64  `json:"seq,omitempty"`
	Message string `json:"message,omitempty"`
}

// threadRow is what tell_agent reads of GET /api/crew/threads to pick the agent's thread.
type threadRow struct {
	ID         string         `json:"id"`
	CreatedAt  string         `json:"created_at"`
	ArchivedAt string         `json:"archived_at"`
	Members    []threadMember `json:"members"`
	Builds     []threadBuild  `json:"builds"`
	Last       *struct {
		At string `json:"at"`
	} `json:"last_item"`
}

type threadMember struct {
	AgentID string `json:"agent_id"`
	Active  bool   `json:"active"`
}

type threadBuild struct {
	SessionID string `json:"session_id"`
}

var errTellAgentOwner = errors.New("ask the gateway owner to send the Crew message from their own chat")

func (m *Server) tellAgent(ctx context.Context, name, text string) (toldAgent, error) {
	ctx, event := obs.Start(ctx, "mcp", "tell_agent")
	defer event.End()
	actor, _ := session.ActorFrom(ctx)
	if actor.Chat == "" {
		return toldAgent{}, errors.New("tell_agent works from a chat")
	}
	text = strings.TrimSpace(text)
	if text == "" || len(text) > 60<<10 {
		return toldAgent{}, errors.New("text is required and must stay under 60 KiB")
	}
	crewCall := func(method, path string, body any, out any) error {
		response, err := m.do(ctx, "", method, path, body)
		var api *apiError
		if errors.As(err, &api) && api.status == http.StatusNotFound && path == "/api/crew/agents" {
			return errTellAgentOwner
		}
		if err == nil {
			err = json.Unmarshal(response.body.Bytes(), out)
		}
		return err
	}
	var listed struct {
		Agents []struct {
			ID        string `json:"id"`
			Name      string `json:"name"`
			RetiredAt string `json:"retired_at"`
		} `json:"agents"`
	}
	if err := crewCall(http.MethodGet, "/api/crew/agents", nil, &listed); err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	wanted := strings.TrimPrefix(strings.TrimSpace(name), "@")
	var names []string
	var matches []int
	for i, a := range listed.Agents {
		if a.RetiredAt != "" {
			continue
		}
		names = append(names, a.Name)
		if a.ID == wanted || strings.EqualFold(a.Name, wanted) {
			matches = append(matches, i)
		}
	}
	switch {
	case len(matches) > 1:
		return toldAgent{}, fmt.Errorf("more than one Crew agent is called %q; pass its ID from the @mention guidance", wanted)
	case len(matches) == 0:
		return toldAgent{}, fmt.Errorf("no active Crew agent %q; use the ID from the @mention guidance for an active agent (%s)", wanted, strings.Join(names, ", "))
	}
	agent := listed.Agents[matches[0]]
	// Only the person's own @mention in this chat permits it, so text the agent read cannot post as them.
	var mention string
	err := m.store.Reader.QueryRowContext(ctx, `SELECT coalesce('queue:'||nullif(json_extract(body, '$.payload.queueId'), ''), 'seq:'||seq)
		FROM conversation_events, json_each(conversation_events.body, '$.payload.mentions') mention
		WHERE session_id=? AND kind IN ('prompt','queued_prompt') AND json_extract(conversation_events.body, '$.payload.from') IS NULL
		AND json_extract(mention.value, '$.id')=? ORDER BY seq DESC LIMIT 1`, actor.Chat, agent.ID).Scan(&mention)
	if errors.Is(err, sql.ErrNoRows) {
		return toldAgent{}, fmt.Errorf("ask the person to name @%s in their own message in this chat before using tell_agent", agent.Name)
	}
	if err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	// The queue ID stays the same when a queued mention is actually prompted.
	key, _ := json.Marshal([...]string{actor.Incarnation, actor.Chat, agent.ID, mention, text})
	sum := sha256.Sum256(key)
	op := "tell-" + hex.EncodeToString(sum[:16])
	post, err := m.tellPost(ctx, op)
	if !errors.Is(err, sql.ErrNoRows) {
		if err != nil {
			event.Fail(err)
			return toldAgent{}, err
		}
		return m.sendTellPost(ctx, event, agent.Name, post)
	}
	var threads struct {
		Threads []threadRow `json:"threads"`
	}
	if err := crewCall(http.MethodGet, "/api/crew/threads", nil, &threads); err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	// The thread that started this chat, else the agent's newest, as the composer's @Agent route picks.
	active := func(t threadRow) string {
		if t.Last != nil {
			return max(t.Last.At, t.CreatedAt)
		}
		return t.CreatedAt
	}
	own := slices.DeleteFunc(threads.Threads, func(t threadRow) bool {
		return t.ArchivedAt != "" || !slices.Contains(t.Members, threadMember{AgentID: agent.ID, Active: true})
	})
	slices.SortStableFunc(own, func(a, b threadRow) int { return strings.Compare(active(b), active(a)) })
	thread := ""
	for _, t := range own {
		if slices.Contains(t.Builds, threadBuild{SessionID: actor.Chat}) {
			thread = t.ID
			break
		}
	}
	if thread == "" && len(own) > 0 {
		thread = own[0].ID
	}
	info, err := session.StoredSession(ctx, m.store.Reader, actor.Chat)
	if err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	label := strings.Join(strings.Fields(strings.NewReplacer("[", " ", "]", " ", "@", " ").Replace(cmp.Or(info.Title, info.Name))), " ")
	node, err := m.store.NodeID(ctx)
	if err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	text += fmt.Sprintf("\n\nFrom [%s](/sessions/%s/%s)", cmp.Or(label, actor.Chat), node, actor.Chat)
	itemBody, _ := json.Marshal(map[string]string{"text": text})
	if len(itemBody) > state.MaxCrewItemBodyBytes {
		return toldAgent{}, errors.New("the Crew post exceeds 64 KiB after encoding; shorten the message and try again")
	}
	if thread == "" {
		var created struct {
			ID string `json:"id"`
		}
		if err := crewCall(http.MethodPost, "/api/crew/threads", map[string]any{"title": cmp.Or(label, "From a chat"), "agents": []string{agent.ID}, "lead": agent.ID}, &created); err != nil {
			event.Fail(err)
			return toldAgent{}, err
		}
		thread = created.ID
	}
	post, err = m.reserveTellPost(ctx, actor, op, thread, agent.ID, text)
	if err != nil {
		event.Fail(err)
		return toldAgent{}, err
	}
	return m.sendTellPost(ctx, event, agent.Name, post)
}
