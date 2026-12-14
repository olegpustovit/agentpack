package omp

import (
	"encoding/json"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const sessionSteeringMethod = "_session/steering"

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	plan := nativePlan(3)
	if len(plan) == 3 {
		ctx.Arguments = []string{plan[0]}
		if ctx.CodeMode {
			tools := plan[1]
			if !ctx.ReplaceSubagents {
				tools = plan[2]
			}
			ctx.Arguments = append(ctx.Arguments, tools)
		}
	} else {
		ctx.Arguments = []string{"acp"}
		if ctx.CodeMode {
			ctx.Arguments = append(ctx.Arguments, "--tools="+strings.Join(codeModeTools(ctx), ","))
		}
	}
	command, finish, err := launch(ctx)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	return base.ACPLaunch{Cmd: command, Finish: finish, Rewrite: rewriteNativeClientLine}, nil
}

func rewriteNativeClientLine(line []byte) []byte {
	result := nativePlan(4, string(line))
	if len(result) != 1 {
		return rewriteClientLine(line)
	}
	if result[0] == "unchanged" {
		return line
	}
	return []byte(result[0])
}

func rewriteClientLine(line []byte) []byte {
	var envelope map[string]any
	if err := json.Unmarshal(line, &envelope); err != nil {
		return line
	}
	method, _ := envelope["method"].(string)
	params, _ := envelope["params"].(map[string]any)
	if params == nil {
		return line
	}
	switch method {
	case sessionSteeringMethod:
		if rewritten := rewriteSteeringToPrompt(envelope, params); rewritten != nil {
			return rewritten
		}
	case "session/prompt":
		if rewritten, ok := mergeSteeringMetaPrompt(envelope, params); ok {
			return rewritten
		}
	}
	return line
}

func rewriteSteeringToPrompt(envelope, params map[string]any) []byte {
	prompt := params["prompt"]
	if prompt == nil {
		if text, ok := params["text"].(string); ok && text != "" {
			prompt = []any{map[string]any{"type": "text", "text": text}}
		}
	}
	if prompt == nil {
		return nil
	}
	outParams := map[string]any{
		"sessionId": params["sessionId"],
		"prompt":    prompt,
	}
	for _, key := range []string{"_meta", "mode", "model"} {
		if v, ok := params[key]; ok {
			outParams[key] = v
		}
	}
	if meta, ok := outParams["_meta"].(map[string]any); ok {
		delete(meta, "steering")
		if len(meta) == 0 {
			delete(outParams, "_meta")
		}
	}
	out := map[string]any{
		"jsonrpc": envelope["jsonrpc"],
		"method":  "session/prompt",
		"params":  outParams,
	}
	if id, ok := envelope["id"]; ok {
		out["id"] = id
	}
	encoded, err := json.Marshal(out)
	if err != nil {
		return nil
	}
	return encoded
}

func mergeSteeringMetaPrompt(envelope, params map[string]any) ([]byte, bool) {
	meta, _ := params["_meta"].(map[string]any)
	if meta == nil {
		return nil, false
	}
	steering, _ := meta["steering"].(map[string]any)
	if steering == nil {
		return nil, false
	}
	text, _ := steering["text"].(string)
	if text == "" {
		if message, ok := steering["message"].(string); ok {
			text = message
		}
	}
	if text == "" {
		return nil, false
	}
	prompt, _ := params["prompt"].([]any)
	merged := append([]any{map[string]any{"type": "text", "text": text}}, prompt...)
	outParams := map[string]any{}
	for k, v := range params {
		outParams[k] = v
	}
	outParams["prompt"] = merged
	delete(meta, "steering")
	if len(meta) == 0 {
		delete(outParams, "_meta")
	}
	out := map[string]any{
		"jsonrpc": envelope["jsonrpc"],
		"method":  "session/prompt",
		"params":  outParams,
	}
	if id, ok := envelope["id"]; ok {
		out["id"] = id
	}
	encoded, err := json.Marshal(out)
	if err != nil {
		return nil, false
	}
	return encoded, true
}

// codeModeTools are the OMP built-ins a code mode chat keeps: those that do not act on the machine.
// --tools leaves MCP tools, agentpack's execute among them, enabled (verified on omp 18.20.2).
// shortcut: MCP servers staged for OMP stay direct tools beside execute; hide them when OMP can
// disable one server per session.
func codeModeTools(ctx base.LaunchContext) []string {
	tools := []string{"todo", "web_search"}
	if !ctx.ReplaceSubagents {
		tools = append(tools, "task")
	}
	return tools
}
