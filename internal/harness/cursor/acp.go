package cursor

import (
	"bytes"
	"encoding/json"
	"os"
	"regexp"
	"slices"
	"strconv"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/hooks"
)

var cursorExtensionKinds = map[string]struct{}{
	"ask_question":   {},
	"create_plan":    {},
	"update_todos":   {},
	"task":           {},
	"generate_image": {},
}

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	return acpLaunchWithPlan(ctx, nativePlan)
}

func acpLaunchWithPlan(ctx base.LaunchContext, plan planCall) (base.ACPLaunch, error) {
	command, finish, err := launchWithPlan(ctx, "acp", plan)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	// Cursor's server defines its tools and nothing hides them. Code mode refuses the commands it
	// asks permission for, and codeModeHook denies writes, deletes and MCP tools, which it never
	// asks for (verified on cursor-agent 2026.12.01).
	result := base.ACPLaunch{Cmd: command, Finish: finish, ClientPermissionBypass: true, Refuse: refuseActing(ctx.CodeMode, plan), AdaptAgent: func(line []byte) base.AgentAdaptResult {
		return adaptAgentLineWithPlan(line, plan)
	}}
	if ctx.CodeMode {
		result.CodeModeDenied = codeModeDenied
	}
	return result, nil
}

// shortcut: Cursor exposes a shared permissionDenied flag for hook and policy denials. Use
// the hook reason if Cursor includes it in ACP output.
func codeModeDenied(rawOutput any) bool {
	output, _ := rawOutput.(map[string]any)
	denied, _ := output["permissionDenied"].(bool)
	return denied
}

// refuseActing refuses, in code mode, the commands and edits Cursor asks permission for.
func refuseActing(codeMode bool, plan planCall) func(string, any) bool {
	if !codeMode {
		return nil
	}
	return func(kind string, _ any) bool {
		if decision := plan(opRefuse, kind); len(decision) == 1 {
			return decision[0] == "1"
		}
		return slices.Contains([]string{"execute", "edit", "delete", "move"}, kind)
	}
}

// codeModeEnv marks a code mode chat's Cursor process; the shared fake home's hook reads it.
const codeModeEnv = "AGENTPACK_CODE_MODE"

// codeModeHook runs before Cursor's acting tools and every MCP tool except agentpack's own.
func codeModeHook() map[string]any {
	return map[string]any{
		"type":    "command",
		"command": hooks.ExecutableCommand() + " hook-exec code-mode --target cursor",
		"matcher": `^(Write|Delete|Shell|WriteShellStdin|ComputerUse|MCP:(?!(execute|wait_cell|tool_search)$).*)$`,
	}
}

// CodeModeDecision is codeModeHook's answer: deny in a code mode chat, otherwise no opinion.
func CodeModeDecision() map[string]any {
	if os.Getenv(codeModeEnv) == "" {
		return map[string]any{}
	}
	return map[string]any{"permission": "deny", "user_message": "Code mode: do this inside an agentpack execute script (sh, write, edit, apply_patch, MCP tools)."}
}

// Cursor appends a failed model request to the message it was writing ("Error: RetriableError:
// [unavailable] Error") and ends the turn normally.
var runError = regexp.MustCompile(`(?:^|\n)Error: \w+Error: [^\n]*$`)

func runFailure(text string, plan planCall) string {
	line := text[strings.LastIndexByte(text, '\n')+1:]
	if result := plan(opRunError, line); len(result) == 1 {
		if result[0] == "1" {
			return line
		}
		return ""
	}
	return runError.FindString(text)
}

func adaptAgentLine(line []byte) base.AgentAdaptResult {
	return adaptAgentLineWithPlan(line, nativePlan)
}

func adaptAgentLineWithPlan(line []byte, plan func(uint32, ...string) []string) base.AgentAdaptResult {
	var envelope struct {
		JSONRPC string          `json:"jsonrpc"`
		ID      json.RawMessage `json:"id,omitempty"`
		Method  string          `json:"method"`
		Params  json.RawMessage `json:"params"`
	}
	if err := json.Unmarshal(line, &envelope); err != nil {
		return base.AgentAdaptResult{}
	}
	if envelope.Method == "session/update" && bytes.Contains(line, []byte("Error: ")) {
		if text, ok := base.AgentMessageText(line); ok {
			if failure := runFailure(text, plan); failure != "" {
				return base.AgentAdaptResult{Log: []base.LogKind{base.TurnFailedNotice("Cursor's run failed", strings.TrimSpace(failure))}}
			}
		}
	}
	if !strings.HasPrefix(envelope.Method, "cursor/") {
		return base.AgentAdaptResult{}
	}
	request := len(envelope.ID) > 0 && string(envelope.ID) != "null"
	kind, forwardMethod := "", ""
	if result := plan(5, envelope.Method, strconv.FormatBool(request)); len(result) == 1 || len(result) == 2 {
		kind = result[0]
		if kind == "drop" {
			return base.AgentAdaptResult{Forward: []byte{}}
		}
		if len(result) == 2 {
			forwardMethod = result[1]
		}
	} else {
		kind = strings.TrimPrefix(envelope.Method, "cursor/")
		switch cursorExtensionDecision(kind, plan) {
		case "drop":
			return base.AgentAdaptResult{Forward: []byte{}}
		case "request":
			if request {
				forwardMethod = "_agentpack/cursor/" + kind
			}
		}
	}
	payload := envelope.Params
	if len(payload) == 0 {
		payload = json.RawMessage("{}")
	}
	result := base.AgentAdaptResult{
		Forward: []byte{},
		Log:     []base.LogKind{{Kind: kind, Payload: payload}},
	}
	if forwardMethod != "" {
		// The SDK handles extension requests only in ACP's underscore namespace.
		envelope.Method = forwardMethod
		result.Forward, _ = json.Marshal(envelope)
	}
	return result
}

func cursorExtensionDecision(kind string, plan func(uint32, ...string) []string) string {
	if result := plan(4, kind); len(result) == 1 {
		return result[0]
	}
	if _, ok := cursorExtensionKinds[kind]; !ok {
		return "drop"
	}
	if kind == "ask_question" || kind == "create_plan" {
		return "request"
	}
	return "notice"
}
