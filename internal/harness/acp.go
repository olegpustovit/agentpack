package harness

import (
	"context"
	"encoding/json"
	"os/exec"
	"time"
)

// ACPLaunch starts an ACP-speaking agent subprocess. Rewrite adjusts client→agent
// JSON-RPC lines; AdaptAgent normalizes agent→client lines into standard ACP plus
// optional harness-specific event-log rows.
type ACPLaunch struct {
	Cmd                  *exec.Cmd
	AuthenticateMethodID string
	Rewrite              func([]byte) []byte
	PrepareSession       func() (func([]byte) []byte, error)
	AdaptAgent           func([]byte) AgentAdaptResult
	// RepairSession runs before loading or forking a persisted native session. Its message is shown in chat.
	RepairSession func(ctx context.Context, sessionID string) (string, error)
	// HistoryFailure identifies a failed turn that requires replacing the agent to read the repaired history.
	HistoryFailure func(string) bool
	// ClientPermissionBypass lets Agentpack offer Bypass Permissions and answer ACP approval requests.
	ClientPermissionBypass bool
	// Refuse answers a permission request with a refusal before anyone is asked, even under
	// bypass, given the tool's ACP kind and raw input. Code mode sets it for an agent that asks
	// before the tools it cannot hide (Cursor's commands and edits, Grok's MCP tools).
	Refuse func(kind string, rawInput any) bool
	// CodeModeDenied identifies a native result denied by the harness's code mode hook.
	CodeModeDenied func(rawOutput any) bool
	// UnpromptedUsageSettle closes an unprompted cycle with a synthetic turn_end after a
	// parent usage_update stays quiet for this long (Antigravity's background-task wakeups
	// stream session/update notifications with no session/prompt RPC or idle signal).
	UnpromptedUsageSettle time.Duration
	// QueuesPrompts: the adapter accepts a session/prompt while a turn runs and the agent takes
	// it in at its next model-cycle boundary, answering each prompt separately. Agentpack then
	// sends agent messages at once and queued prompts at each cycle end instead of at turn_end.
	QueuesPrompts bool
	// Steers: the adapter serves _session/steering, which hands a prompt to the running turn
	// without session/cancel, so a steer keeps the agent's background work alive.
	Steers bool
	// PromptSteers reports whether an initialized agent steers a running turn when sent a second
	// concurrent session/prompt without session/cancel (Antigravity >= 1.5.0).
	PromptSteers func(ACPInitializeInfo) bool
	// Finish runs once the adapter has started or failed to start; nil when there is nothing to do.
	Finish func() error
	// Release runs after the adapter exits, or after a failed start.
	Release func() error
}

// ACPInitializeInfo holds agent identity and capability metadata from ACP initialize.
type ACPInitializeInfo struct {
	AgentName        string
	AgentVersion     string
	CapabilitiesMeta map[string]any
}

// Finished runs Finish when the harness set one.
func (launch ACPLaunch) Finished() error {
	if launch.Finish == nil {
		return nil
	}
	return launch.Finish()
}

// LogKind is one synthetic event-log row produced by AdaptAgent.
type LogKind struct {
	Kind    string
	Payload json.RawMessage
}

// TurnFailedNotice is the row an adapter logs when its agent reports, only as message text, that
// its provider failed the turn (a spent quota, a crashed run). Agent tasks fail on it.
func TurnFailedNotice(title, description string) LogKind {
	payload, _ := json.Marshal(map[string]any{"sessionUpdate": "notice", "severity": "error", "title": title, "description": description, "turnFailed": true})
	return LogKind{Kind: "notice", Payload: payload}
}

// AgentMessageText is the text of an agent stdout session/update agent_message_chunk line.
func AgentMessageText(line []byte) (string, bool) {
	var message struct {
		Method string `json:"method"`
		Params struct {
			Update struct {
				Kind    string `json:"sessionUpdate"`
				Content struct {
					Text string `json:"text"`
				} `json:"content"`
			} `json:"update"`
		} `json:"params"`
	}
	if json.Unmarshal(line, &message) != nil || message.Method != "session/update" || message.Params.Update.Kind != "agent_message_chunk" {
		return "", false
	}
	return message.Params.Update.Content.Text, true
}

// AgentAdaptResult is the outcome of adapting one agent stdout JSON-RPC line.
// Forward nil leaves the line unchanged; non-nil replaces it (empty drops it).
type AgentAdaptResult struct {
	Forward []byte
	Log     []LogKind
	// Later runs off the agent's stdout path; its rows follow whatever the agent sent meanwhile.
	Later func() []LogKind
}
