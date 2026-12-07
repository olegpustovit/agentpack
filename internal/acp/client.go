package acp

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"strconv"
	"sync"
	"sync/atomic"
	"time"

	sdkacp "github.com/coder/acp-go-sdk"
)

// HarnessClient is the agentpack ACP client: permissions via Broker, updates to EventLog, fs confined to workspace.
type HarnessClient struct {
	Root      string
	Log       *EventLog
	Broker    *Broker
	Terminals *TerminalPool

	// Restricted disables worker-side capabilities for one-shot crew turns.
	Restricted        bool
	restrictedSession atomic.Pointer[sdkacp.SessionId]

	// AutoApprove reports that the agent runs in a mode where the user chose never to be asked.
	// Some agents still request permission then (Claude Code for commands outside the project).
	AutoApprove func() bool

	// Refuse refuses a permission request before anyone is asked, given the tool's kind and raw
	// input, so a code mode agent that cannot hide a tool acts through scripts instead.
	Refuse func(kind string, rawInput any) bool
	// CodeModeDenied identifies a native result denied by the harness's code mode hook.
	CodeModeDenied func(rawOutput any) bool

	// StoreImage saves images agents and tools send; nil shows them as a short text instead.
	StoreImage ImageStore

	// SuppressUserEcho reports whether a parent-session user_message_chunk echoes a prompt this
	// client already logged, so delayed echoes during live steering are not recorded twice.
	SuppressUserEcho func(sdkacp.ContentBlock) bool

	requestPrefix   string
	requestSequence atomic.Uint64
	updates         *notificationGate
	toolMu          sync.Mutex
	toolPermissions map[toolInputKey]bool // true if refused, false if sent to the broker; retained until the result
}

var _ sdkacp.Client = (*HarnessClient)(nil)
var _ sdkacp.ExtensionMethodHandler = (*HarnessClient)(nil)

// NewHarnessClient wires a client implementation for ClientSideConnection.
func NewHarnessClient(root string, log *EventLog, broker *Broker) *HarnessClient {
	if broker == nil {
		broker = NewBroker(nil, nil, nil, nil)
	}
	if log == nil {
		log = NewEventLog(0)
	}
	return &HarnessClient{Root: root, Log: log, Broker: broker, Terminals: NewTerminalPool(), requestPrefix: rand.Text()}
}
func (c *HarnessClient) nextRequestID(kind string) string {
	return kind + "-" + c.requestPrefix + "-" + strconv.FormatUint(c.requestSequence.Add(1), 10)
}

func (c *HarnessClient) permissionRequestID(toolCallID sdkacp.ToolCallId) (string, error) {
	if toolCallID == "" {
		return "", errors.New("permission request is missing a tool call ID")
	}
	return c.nextRequestID("permission"), nil
}

// NewClientSideConnection returns an SDK client connection over the given transport.
func (c *HarnessClient) NewClientSideConnection(peerInput io.Writer, peerOutput io.Reader) *sdkacp.ClientSideConnection {
	log := c.Log
	if c.Restricted {
		log = nil // Only accept typed updates from the bound parent session.
	}
	c.updates = newNotificationGate(peerOutput, log)
	conn := sdkacp.NewClientSideConnection(gatedClient{Client: c, gate: c.updates}, peerInput, c.updates)
	if c.Restricted {
		// SDK parse errors can include the raw frame. The worker records the turn outcome instead.
		conn.SetLogger(slog.New(slog.DiscardHandler))
	}
	c.Broker.setCancelSession(func(ctx context.Context, sessionID string) error {
		return conn.Cancel(ctx, sdkacp.CancelNotification{SessionId: sdkacp.SessionId(sessionID)})
	})
	return conn
}

// DrainSessionUpdates waits for queued handlers after the connection reader has stopped.
// SDK Done closes before those handlers finish; session/load already has its own SDK barrier.
func (c *HarnessClient) DrainSessionUpdates(ctx context.Context) error {
	g := c.updates
	if g == nil {
		return errors.New("ACP connection is not initialized")
	}
	stop := context.AfterFunc(ctx, func() {
		g.mu.Lock()
		g.cond.Broadcast()
		g.mu.Unlock()
	})
	defer stop()
	g.mu.Lock()
	defer g.mu.Unlock()
	for g.inflight != 0 && ctx.Err() == nil {
		g.cond.Wait()
	}
	return ctx.Err()
}

func (c *HarnessClient) RequestPermission(ctx context.Context, p sdkacp.RequestPermissionRequest) (sdkacp.RequestPermissionResponse, error) {
	if c.Restricted {
		return refusal(p.Options), nil
	}
	if c.Refuse != nil {
		var kind string
		if p.ToolCall.Kind != nil {
			kind = string(*p.ToolCall.Kind)
		}
		if c.Refuse(kind, p.ToolCall.RawInput) {
			sub := subagentID(c.Log.subagentSession(string(p.SessionId)), p.ToolCall.Meta)
			c.toolMu.Lock()
			c.rememberToolPermission(p.ToolCall.ToolCallId, sub, true)
			c.logCodeModeRefusal(p.ToolCall.ToolCallId, sub)
			c.toolMu.Unlock()
			return refusal(p.Options), nil
		}
	}
	return c.askPermission(ctx, p)
}

// refusal picks a reject option, or cancels when the agent offers none.
func refusal(options []sdkacp.PermissionOption) sdkacp.RequestPermissionResponse {
	for _, kind := range []sdkacp.PermissionOptionKind{sdkacp.PermissionOptionKindRejectOnce, sdkacp.PermissionOptionKindRejectAlways} {
		for _, option := range options {
			if option.Kind == kind {
				return sdkacp.RequestPermissionResponse{Outcome: sdkacp.RequestPermissionOutcome{Selected: &sdkacp.RequestPermissionOutcomeSelected{OptionId: option.OptionId}}}
			}
		}
	}
	return sdkacp.RequestPermissionResponse{Outcome: sdkacp.RequestPermissionOutcome{Cancelled: &sdkacp.RequestPermissionOutcomeCancelled{}}}
}

// askPermission is the one permission prompt, for the agent's own requests and for code mode's
// sh: auto-approve (bypass and helpers), the broker, the permission_request entry and the wait.
func (c *HarnessClient) askPermission(ctx context.Context, p sdkacp.RequestPermissionRequest) (sdkacp.RequestPermissionResponse, error) {
	id, err := c.permissionRequestID(p.ToolCall.ToolCallId)
	if err != nil {
		return sdkacp.RequestPermissionResponse{}, err
	}
	allow, canAllow := allowOnce(p.Options)
	autoApprove := canAllow && c.AutoApprove != nil
	if autoApprove && c.AutoApprove() {
		return sdkacp.RequestPermissionResponse{
			Outcome: sdkacp.RequestPermissionOutcome{Selected: &sdkacp.RequestPermissionOutcomeSelected{OptionId: allow}},
		}, nil
	}
	if err := c.Broker.Begin(id); err != nil {
		return sdkacp.RequestPermissionResponse{}, err
	}
	defer c.Broker.End(id)
	subagent := subagentID(c.Log.subagentSession(string(p.SessionId)), p.ToolCall.Meta)
	if c.CodeModeDenied != nil && p.SessionId != "" {
		c.toolMu.Lock()
		c.rememberToolPermission(p.ToolCall.ToolCallId, subagent, false)
		c.toolMu.Unlock()
	}
	c.Log.Append("permission_request", time.Now().UnixMilli(), stampSubagent(permissionRequestPayload(id, p), subagent))
	if autoApprove {
		c.Broker.markPermissionReady(id, string(allow))
		// The mode may have changed while the request was being published.
		if c.AutoApprove() {
			_ = c.Broker.ResolvePermission(ctx, c.Log, id, string(allow))
		}
	}
	opt, err := c.waitAnswer(ctx, "permission", "requestId", id)
	if err != nil {
		return sdkacp.RequestPermissionResponse{}, err
	}
	for _, choice := range p.Options {
		if string(choice.OptionId) == opt {
			return sdkacp.RequestPermissionResponse{
				Outcome: sdkacp.RequestPermissionOutcome{
					Selected: &sdkacp.RequestPermissionOutcomeSelected{OptionId: choice.OptionId},
				},
			}, nil
		}
	}
	return sdkacp.RequestPermissionResponse{
		Outcome: sdkacp.RequestPermissionOutcome{
			Cancelled: &sdkacp.RequestPermissionOutcomeCancelled{},
		},
	}, nil
}

// AskCommand asks the chat whether the command named title may run, as the execute tool call
// toolCallID, which the caller has logged. It reports whether the answer allowed it.
func (c *HarnessClient) AskCommand(ctx context.Context, toolCallID, title string) (bool, error) {
	kind := sdkacp.ToolKindExecute
	response, err := c.askPermission(ctx, sdkacp.RequestPermissionRequest{
		ToolCall: sdkacp.ToolCallUpdate{ToolCallId: sdkacp.ToolCallId(toolCallID), Title: &title, Kind: &kind},
		Options: []sdkacp.PermissionOption{
			{OptionId: "allow", Name: "Allow", Kind: sdkacp.PermissionOptionKindAllowOnce},
			{OptionId: "reject", Name: "Reject", Kind: sdkacp.PermissionOptionKindRejectOnce},
		},
	})
	return err == nil && response.Outcome.Selected != nil && response.Outcome.Selected.OptionId == "allow", err
}

// LogCellUpdate records a tool call update the agent did not send, as the agent's own rows are,
// stamped with the code-mode cell that made it.
func (c *HarnessClient) LogCellUpdate(u sdkacp.SessionUpdate, cell string) {
	if kind, payload := sessionUpdateLogEntry(u, c.StoreImage); kind != "" {
		c.Log.Append(kind, time.Now().UnixMilli(), stampField(payload, CellKey, cell))
	}
}

func (c *HarnessClient) BindRestrictedSession(id sdkacp.SessionId) {
	c.restrictedSession.Store(&id)
}

func (c *HarnessClient) SessionUpdate(ctx context.Context, n sdkacp.SessionNotification) error {
	if c.Restricted {
		id := c.restrictedSession.Load()
		if id == nil || *id != n.SessionId {
			return nil
		}
	}
	subagent := subagentID(c.Log.subagentSession(string(n.SessionId)), sessionUpdateMeta(n.Update))
	if subagent == "" && n.Update.UserMessageChunk != nil && c.SuppressUserEcho != nil &&
		c.SuppressUserEcho(n.Update.UserMessageChunk.Content) {
		return nil
	}
	if c.Refuse != nil || c.CodeModeDenied != nil {
		var id sdkacp.ToolCallId
		var status sdkacp.ToolCallStatus
		var output any
		if call := n.Update.ToolCall; call != nil {
			id, status, output = call.ToolCallId, call.Status, call.RawOutput
		} else if update := n.Update.ToolCallUpdate; update != nil {
			id, output = update.ToolCallId, update.RawOutput
			if update.Status != nil {
				status = *update.Status
			}
		}
		if id != "" {
			c.toolMu.Lock()
			defer c.toolMu.Unlock()
			key := toolInputKey{call: string(id), child: subagent}
			refused, handled := c.toolPermissions[key]
			if status == sdkacp.ToolCallStatusCompleted || status == sdkacp.ToolCallStatusFailed {
				delete(c.toolPermissions, key)
			}
			if refused {
				return nil // the refusal was already recorded before the agent could send this update
			}
			if !handled && c.CodeModeDenied != nil && c.CodeModeDenied(output) {
				c.logCodeModeRefusal(id, subagent)
				return nil
			}
		}
	}
	kind, payload := sessionUpdateLogEntry(n.Update, c.StoreImage)
	if kind == "" {
		return nil
	}
	c.Log.Append(kind, time.Now().UnixMilli(), stampSubagent(payload, subagent))
	return nil
}

func (c *HarnessClient) rememberToolPermission(id sdkacp.ToolCallId, subagent string, refused bool) {
	if id == "" {
		return
	}
	if c.toolPermissions == nil {
		c.toolPermissions = make(map[toolInputKey]bool)
	}
	c.toolPermissions[toolInputKey{call: string(id), child: subagent}] = refused
}

func (c *HarnessClient) logCodeModeRefusal(id sdkacp.ToolCallId, subagent string) {
	if id == "" {
		return
	}
	payload := mustJSON(struct {
		ToolCallID sdkacp.ToolCallId `json:"toolCallId"`
		Status     string            `json:"status"`
		Refused    bool              `json:"_codeModeRefused"`
	}{ToolCallID: id, Status: "failed", Refused: true})
	c.Log.Append("tool_call_update", time.Now().UnixMilli(), stampSubagent(payload, subagent))
}

func (c *HarnessClient) HandleExtensionMethod(ctx context.Context, method string, params json.RawMessage) (any, error) {
	if c.Restricted {
		return nil, sdkacp.NewMethodNotFound(method)
	}
	switch method {
	case "_agentpack/cursor/ask_question":
		return c.cursorAskQuestion(ctx, params)
	case "_agentpack/cursor/create_plan":
		return c.cursorCreatePlan(ctx, params)
	default:
		return nil, sdkacp.NewMethodNotFound(method)
	}
}

type cursorAskQuestionRequest struct {
	ToolCallID string `json:"toolCallId"`
	Title      string `json:"title,omitempty"`
	Questions  []struct {
		ID            string `json:"id"`
		Prompt        string `json:"prompt"`
		AllowMultiple *bool  `json:"allowMultiple,omitempty"`
		Options       []struct {
			ID    string `json:"id"`
			Label string `json:"label"`
		} `json:"options"`
	} `json:"questions"`
}

func (c *HarnessClient) cursorAskQuestion(ctx context.Context, params json.RawMessage) (any, error) {
	var request cursorAskQuestionRequest
	if err := json.Unmarshal(params, &request); err != nil {
		return nil, err
	}
	if request.ToolCallID == "" || len(request.Questions) == 0 {
		return nil, errors.New("cursor ask_question requires a toolCallId and questions")
	}
	answers := make([]map[string]any, 0, len(request.Questions))
	for _, question := range request.Questions {
		if question.ID == "" || question.Prompt == "" || len(question.Options) == 0 {
			return nil, errors.New("cursor question requires an id, prompt, and options")
		}
		choices := make([]string, 0, len(question.Options))
		optionIDs := make([]string, 0, len(question.Options))
		valid := make(map[string]struct{}, len(question.Options))
		for _, option := range question.Options {
			if option.ID == "" || option.Label == "" {
				return nil, errors.New("cursor question option requires an id and label")
			}
			choices = append(choices, option.Label)
			optionIDs = append(optionIDs, option.ID)
			valid[option.ID] = struct{}{}
		}
		payload := map[string]any{
			"toolCallId": request.ToolCallID,
			"questionId": question.ID,
			"prompt":     question.Prompt,
			"choices":    choices,
			"optionIds":  optionIDs,
		}
		if request.Title != "" {
			payload["title"] = request.Title
		}
		if question.AllowMultiple != nil {
			payload["allowMultiple"] = *question.AllowMultiple
		}
		value, err := c.waitElicitation(ctx, payload)
		if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
			return map[string]any{"outcome": map[string]any{"outcome": "cancelled"}}, nil
		}
		if err != nil {
			return nil, err
		}
		var selected []string
		if question.AllowMultiple != nil && *question.AllowMultiple {
			if err := json.Unmarshal([]byte(value), &selected); err != nil {
				return nil, errors.New("cursor multiple-choice answer must be a JSON string array")
			}
		} else {
			selected = []string{value}
		}
		for _, id := range selected {
			if _, ok := valid[id]; !ok {
				return nil, errors.New("cursor answer contains an unknown option")
			}
		}
		answers = append(answers, map[string]any{
			"questionId":        question.ID,
			"selectedOptionIds": selected,
		})
	}
	return map[string]any{"outcome": map[string]any{
		"outcome": "answered",
		"answers": answers,
	}}, nil
}

type cursorCreatePlanRequest struct {
	ToolCallID string          `json:"toolCallId"`
	Name       string          `json:"name,omitempty"`
	Overview   string          `json:"overview,omitempty"`
	Plan       string          `json:"plan"`
	Todos      json.RawMessage `json:"todos"`
	IsProject  *bool           `json:"isProject,omitempty"`
	Phases     json.RawMessage `json:"phases,omitempty"`
}

func (c *HarnessClient) cursorCreatePlan(ctx context.Context, params json.RawMessage) (any, error) {
	var request cursorCreatePlanRequest
	if err := json.Unmarshal(params, &request); err != nil {
		return nil, err
	}
	var todos []json.RawMessage
	if request.ToolCallID == "" || request.Plan == "" || json.Unmarshal(request.Todos, &todos) != nil || todos == nil {
		return nil, errors.New("cursor create_plan requires a toolCallId, plan, and todos")
	}
	payload := map[string]any{
		"toolCallId": request.ToolCallID,
		"prompt":     request.Plan,
		"plan":       request.Plan,
		"choices":    []string{"Accept plan", "Reject plan"},
		"todos":      request.Todos,
	}
	if request.Name != "" {
		payload["title"] = request.Name
	}
	if request.Overview != "" {
		payload["overview"] = request.Overview
	}
	if request.IsProject != nil {
		payload["isProject"] = *request.IsProject
	}
	if len(request.Phases) > 0 {
		payload["phases"] = request.Phases
	}
	answer, err := c.waitElicitation(ctx, payload)
	if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
		return map[string]any{"outcome": map[string]any{"outcome": "cancelled"}}, nil
	}
	if err != nil {
		return nil, err
	}
	switch answer {
	case "Accept plan":
		return map[string]any{"outcome": map[string]any{"outcome": "accepted"}}, nil
	case "Reject plan":
		return map[string]any{"outcome": map[string]any{"outcome": "rejected"}}, nil
	default:
		return nil, errors.New("cursor plan answer must accept or reject the plan")
	}
}

func (c *HarnessClient) waitElicitation(ctx context.Context, payload map[string]any) (string, error) {
	id := c.nextRequestID("elicitation")
	if err := c.Broker.Begin(id); err != nil {
		return "", err
	}
	defer c.Broker.End(id)
	payload["elicitationId"] = id
	c.Log.Append("elicitation", time.Now().UnixMilli(), mustJSON(payload))
	return c.waitAnswer(ctx, "elicitation", "elicitationId", id)
}

// waitAnswer waits for the user. When the agent withdraws the request ($/cancel_request), it
// records that, so the thread no longer waits for an answer nobody can give.
func (c *HarnessClient) waitAnswer(ctx context.Context, kind, idField, id string) (string, error) {
	value, err := c.Broker.Wait(ctx, id)
	if err != nil && ctx.Err() != nil {
		c.Log.Append(kind+"_result", time.Now().UnixMilli(), mustJSON(map[string]any{idField: id, "cancelled": true}))
	}
	return value, err
}

var errRestrictedClient = errors.New("worker capability unavailable to crew")

func (c *HarnessClient) ReadTextFile(ctx context.Context, p sdkacp.ReadTextFileRequest) (sdkacp.ReadTextFileResponse, error) {
	if c.Restricted {
		return sdkacp.ReadTextFileResponse{}, errRestrictedClient
	}
	content, err := ReadWorkspaceFile(c.Root, nil, p.Path, p.Line, p.Limit)
	if err != nil {
		return sdkacp.ReadTextFileResponse{}, err
	}
	return sdkacp.ReadTextFileResponse{Content: content}, nil
}

func (c *HarnessClient) WriteTextFile(ctx context.Context, p sdkacp.WriteTextFileRequest) (sdkacp.WriteTextFileResponse, error) {
	if c.Restricted {
		return sdkacp.WriteTextFileResponse{}, errRestrictedClient
	}
	if err := WriteWorkspaceFile(c.Root, nil, p.Path, p.Content); err != nil {
		return sdkacp.WriteTextFileResponse{}, err
	}
	return sdkacp.WriteTextFileResponse{}, nil
}

func (c *HarnessClient) CreateTerminal(ctx context.Context, p sdkacp.CreateTerminalRequest) (sdkacp.CreateTerminalResponse, error) {
	if c.Restricted {
		return sdkacp.CreateTerminalResponse{}, errRestrictedClient
	}
	if c.Terminals == nil {
		c.Terminals = NewTerminalPool()
	}
	id, err := c.Terminals.create(c.Root, nil, p)
	if err != nil {
		return sdkacp.CreateTerminalResponse{}, err
	}
	return sdkacp.CreateTerminalResponse{TerminalId: id}, nil
}

func (c *HarnessClient) KillTerminal(ctx context.Context, p sdkacp.KillTerminalRequest) (sdkacp.KillTerminalResponse, error) {
	if c.Restricted {
		return sdkacp.KillTerminalResponse{}, errRestrictedClient
	}
	if c.Terminals == nil {
		return sdkacp.KillTerminalResponse{}, errUnknownTerminal
	}
	return sdkacp.KillTerminalResponse{}, c.Terminals.kill(p.TerminalId)
}

func (c *HarnessClient) ReleaseTerminal(ctx context.Context, p sdkacp.ReleaseTerminalRequest) (sdkacp.ReleaseTerminalResponse, error) {
	if c.Restricted {
		return sdkacp.ReleaseTerminalResponse{}, errRestrictedClient
	}
	if c.Terminals == nil {
		return sdkacp.ReleaseTerminalResponse{}, errUnknownTerminal
	}
	return sdkacp.ReleaseTerminalResponse{}, c.Terminals.release(ctx, p.TerminalId)
}

func (c *HarnessClient) TerminalOutput(ctx context.Context, p sdkacp.TerminalOutputRequest) (sdkacp.TerminalOutputResponse, error) {
	if c.Restricted {
		return sdkacp.TerminalOutputResponse{}, errRestrictedClient
	}
	if c.Terminals == nil {
		return sdkacp.TerminalOutputResponse{}, errUnknownTerminal
	}
	return c.Terminals.output(p.TerminalId)
}

func (c *HarnessClient) WaitForTerminalExit(ctx context.Context, p sdkacp.WaitForTerminalExitRequest) (sdkacp.WaitForTerminalExitResponse, error) {
	if c.Restricted {
		return sdkacp.WaitForTerminalExitResponse{}, errRestrictedClient
	}
	if c.Terminals == nil {
		return sdkacp.WaitForTerminalExitResponse{}, errUnknownTerminal
	}
	return c.Terminals.wait(ctx, p.TerminalId)
}

func sessionUpdateLogEntry(u sdkacp.SessionUpdate, store ImageStore) (string, json.RawMessage) {
	switch {
	case u.AgentMessageChunk != nil:
		return "agent_message_chunk", marshalChunkPayload(u.AgentMessageChunk.Content, store)
	case u.AgentThoughtChunk != nil:
		return "agent_thought_chunk", marshalChunkPayload(u.AgentThoughtChunk.Content, store)
	case u.UserMessageChunk != nil:
		return "user_message_chunk", marshalChunkPayload(u.UserMessageChunk.Content, store)
	case u.ToolCall != nil:
		return "tool_call", toolContentPayload(mustJSON(u.ToolCall), store)
	case u.ToolCallUpdate != nil:
		return "tool_call_update", toolContentPayload(mustJSON(u.ToolCallUpdate), store)
	case u.Plan != nil:
		return "plan", mustJSON(u.Plan)
	case u.PlanUpdate != nil:
		return "plan_update", mustJSON(u.PlanUpdate)
	case u.PlanRemoved != nil:
		return "plan_removed", mustJSON(u.PlanRemoved)
	case u.AvailableCommandsUpdate != nil:
		return "available_commands_update", mustJSON(u.AvailableCommandsUpdate)
	case u.CurrentModeUpdate != nil:
		return "current_mode_update", mustJSON(u.CurrentModeUpdate)
	case u.ConfigOptionUpdate != nil:
		return "config_option_update", mustJSON(u.ConfigOptionUpdate)
	case u.SessionInfoUpdate != nil:
		return "session_info_update", mustJSON(u.SessionInfoUpdate)
	case u.UsageUpdate != nil:
		return "usage_update", mustJSON(u.UsageUpdate)
	default:
		return "", nil
	}
}

func marshalChunkPayload(block sdkacp.ContentBlock, store ImageStore) json.RawMessage {
	if block.Text != nil {
		return mustJSON(map[string]any{"text": map[string]string{"text": block.Text.Text}})
	}
	return chunkPayload(mustJSON(block), store)
}

func mustJSON(v any) json.RawMessage {
	b, err := json.Marshal(v)
	if err != nil {
		return json.RawMessage("{}")
	}
	return b
}

func permissionRequestPayload(requestID string, p sdkacp.RequestPermissionRequest) json.RawMessage {
	tool := ""
	if p.ToolCall.Kind != nil {
		tool = string(*p.ToolCall.Kind)
	}
	summary := ""
	if p.ToolCall.Title != nil {
		summary = *p.ToolCall.Title
	}
	options := make([]map[string]string, 0, len(p.Options))
	for _, choice := range p.Options {
		options = append(options, map[string]string{"id": string(choice.OptionId), "label": choice.Name, "kind": string(choice.Kind)})
	}
	return mustJSON(map[string]any{
		"requestId":  requestID,
		"toolCallId": string(p.ToolCall.ToolCallId),
		"tool":       tool,
		"summary":    summary,
		"options":    options,
	})
}

// allowOnce picks the one-time allow option, else the persistent one. Once is preferred so an
// automatic answer never writes a standing rule into the agent's own settings.
func allowOnce(options []sdkacp.PermissionOption) (sdkacp.PermissionOptionId, bool) {
	for _, kind := range []sdkacp.PermissionOptionKind{sdkacp.PermissionOptionKindAllowOnce, sdkacp.PermissionOptionKindAllowAlways} {
		for _, option := range options {
			if option.Kind == kind {
				return option.OptionId, true
			}
		}
	}
	return "", false
}
