package omp

import (
	"encoding/json"
	"strconv"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const sessionSteeringMethod = "_session/steering"

const opSteeringMetaSource uint32 = 5

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	return acpLaunchWithPlan(ctx, nativePlan)
}

func acpLaunchWithPlan(ctx base.LaunchContext, plan planCall) (base.ACPLaunch, error) {
	kind := "acp"
	if ctx.CodeMode {
		kind = "code-acp"
		if !ctx.ReplaceSubagents {
			kind = "code-acp-with-task"
		}
	}
	command, finish, err := launchWithPlan(ctx, kind, plan)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	return base.ACPLaunch{Cmd: command, Finish: finish, Rewrite: func(line []byte) []byte {
		return rewriteClientLineWithPlan(line, plan)
	}}, nil
}

func acpArguments(ctx base.LaunchContext, plan planCall) []string {
	if fields := plan(3); len(fields) == 3 {
		if !ctx.CodeMode {
			return fields[:1]
		}
		if ctx.ReplaceSubagents {
			return fields[:2]
		}
		return []string{fields[0], fields[2]}
	}
	if ctx.CodeMode {
		return []string{"acp", "--tools=" + strings.Join(codeModeTools(ctx), ",")}
	}
	return []string{"acp"}
}

func rewriteClientLineWithPlan(line []byte, plan planCall) []byte {
	var envelope map[string]any
	if err := json.Unmarshal(line, &envelope); err != nil {
		return line
	}
	method, _ := envelope["method"].(string)
	params, _ := envelope["params"].(map[string]any)
	if params == nil {
		return line
	}
	steeringText, _ := params["text"].(string)
	meta, _ := params["_meta"].(map[string]any)
	steering, _ := meta["steering"].(map[string]any)
	text, _ := steering["text"].(string)
	message, _ := steering["message"].(string)
	if result := plan(6, method, strconv.FormatBool(params["prompt"] != nil), strconv.FormatBool(steeringText != ""), strconv.FormatBool(text != ""), strconv.FormatBool(message != "")); len(result) == 1 {
		switch result[0] {
		case "steering-prompt", "steering-text":
			if rewritten := rewriteSteeringToPrompt(envelope, params); rewritten != nil {
				return rewritten
			}
		case "prompt-text":
			return mergeSteeringMetaPrompt(envelope, params, meta, text)
		case "prompt-message":
			return mergeSteeringMetaPrompt(envelope, params, meta, message)
		case "unchanged":
			return line
		}
	}
	decision := ""
	if result := plan(4, method); len(result) == 1 {
		decision = result[0]
	} else {
		switch method {
		case sessionSteeringMethod:
			decision = "steer"
		case "session/prompt":
			decision = "prompt"
		}
	}
	switch decision {
	case "steer":
		if rewritten := rewriteSteeringToPrompt(envelope, params); rewritten != nil {
			return rewritten
		}
	case "prompt":
		// Legacy ABI chooses the source using only presence. Go retains all prompt text.
		source := plan(opSteeringMetaSource, strconv.FormatBool(text != ""), strconv.FormatBool(message != ""))
		if len(source) == 1 {
			switch source[0] {
			case "message":
				text = message
			case "none":
				return line
			}
		} else if text == "" {
			text = message
		}
		if text != "" {
			return mergeSteeringMetaPrompt(envelope, params, meta, text)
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

func mergeSteeringMetaPrompt(envelope, params, meta map[string]any, text string) []byte {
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
	encoded, _ := json.Marshal(out)
	return encoded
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
