package grok

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const (
	opACPCommand uint32 = 14
	opRefuseTool uint32 = 15
)

// Grok's ACP agent needs an existing login; the worker authenticates with the advertised "grok.com" method.
func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	return acpLaunchWithPlan(ctx, nativePlan)
}

func acpLaunchWithPlan(ctx base.LaunchContext, plan func(uint32, ...string) []string) (base.ACPLaunch, error) {
	home, err := StagingHome(ctx.ProjectRoot, ctx.Mode.Name())
	if err != nil {
		return base.ACPLaunch{}, err
	}
	hasCredentials, err := grokACPCredentialsAvailable(home)
	if err != nil {
		return base.ACPLaunch{}, fmt.Errorf("inspect Grok ACP credentials: %w", err)
	}
	if !hasCredentials {
		return base.ACPLaunch{}, errors.New("Grok ACP requires a stored login; sign in with Grok before starting chat")
	}
	binary, err := base.Grok.Resolve()
	if err != nil {
		return base.ACPLaunch{}, err
	}
	recipe, authMethod, codeMode := acpCommandPlan(ctx, home, plan)
	command, finish, err := commandForHome(binary, home, recipe)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	launch := base.ACPLaunch{
		Cmd: command, Finish: finish, AuthenticateMethodID: authMethod,
		AdaptAgent: func(line []byte) base.AgentAdaptResult { return adaptAgentFrame(line, plan) },
	}
	if codeMode {
		launch.Rewrite = func(line []byte) []byte { return rewriteClientFrame(line, plan) }
		launch.Refuse = func(_ string, input any) bool { return refuseOtherMCP(input, plan) }
	}
	return launch, nil
}

func acpCommandPlan(ctx base.LaunchContext, home string, plan func(uint32, ...string) []string) (commandPlan, string, bool) {
	if ctx.WorkspaceRoot == "" {
		ctx.WorkspaceRoot = base.WorkspaceRoot(ctx.ProjectRoot)
	}
	fields := plan(opACPCommand, home, ctx.WorkspaceRoot, strconv.FormatBool(ctx.Yolo), strconv.FormatBool(ctx.CodeMode))
	if len(fields) >= 6 && fields[0] == "plan" && (fields[2] == "plain" || fields[2] == "code-mode") {
		return commandPlan{Argv: fields[4:], Env: fields[3:4]}, fields[1], fields[2] == "code-mode"
	}
	args := plan(3)
	if len(args) != 3 {
		args = []string{"agent", "stdio", "grok.com"}
	}
	ctx.Arguments = args[:2]
	return launchCommandPlan(ctx, home, plan), args[2], ctx.CodeMode
}

// codeModeProfile is the agent a code mode session runs as: Grok's default agent without the
// tools code mode's scripts replace. Grok Build takes a whole agent definition in
// _meta.agentProfile and falls back to its default agent when it cannot parse one
// (xai-org/grok-build, xai-grok-shell upload/turn.rs); disallowedTools matches tool ids or
// their short names (xai-grok-agent config.rs), and an id Grok lacks is ignored.
var codeModeProfile = map[string]any{
	"name":        "grok-build-plan",
	"description": "Grok Build agent with plan mode support.",
	"disallowedTools": []string{
		"bash", "run_terminal_command", "run_terminal_cmd", "read_file", "search_replace", "write", "edit", "apply_patch",
		"list_dir", "grep", "monitor", "hashline_read", "hashline_edit", "hashline_grep",
	},
}

// refuseOtherMCP refuses Grok's MCP calls to servers other than agentpack's: the profile's
// disallowedTools does not reach MCP tools, which Grok calls through use_tool as <server>__<tool>
// and asks permission for (verified on grok 1.0.100).
func refuseOtherMCP(rawInput any, plan func(uint32, ...string) []string) bool {
	input, _ := rawInput.(map[string]any)
	name, _ := input["tool_name"].(string)
	if result := plan(opRefuseTool, name); len(result) == 1 {
		switch result[0] {
		case "refuse":
			return true
		case "allow":
			return false
		}
	}
	return strings.Contains(name, "__") && !strings.HasPrefix(name, "agentpack__")
}

// rewriteClientFrame adds the profile to requests that pick a session's agent.
func rewriteClientFrame(line []byte, plan func(uint32, ...string) []string) []byte {
	var envelope map[string]any
	if json.Unmarshal(line, &envelope) != nil {
		return line
	}
	method, _ := envelope["method"].(string)
	var profile any = codeModeProfile
	if result := plan(10, method); len(result) == 1 {
		if result[0] == "unchanged" {
			return line
		}
		profile = json.RawMessage(result[0])
	} else if result := plan(5, method); len(result) == 1 {
		if result[0] != "profile" {
			return line
		}
	} else {
		switch method {
		case "session/new", "session/load", "session/resume":
		default:
			return line
		}
	}
	params, _ := envelope["params"].(map[string]any)
	if params == nil {
		return line
	}
	meta, _ := params["_meta"].(map[string]any)
	if meta == nil {
		meta = map[string]any{}
	}
	meta["agentProfile"] = profile
	params["_meta"] = meta
	data, err := json.Marshal(envelope)
	if err != nil {
		return line
	}
	return data
}

func grokACPCredentialsAvailable(home string) (bool, error) {
	shared, err := sharedCredentialsDir()
	if err != nil {
		return false, err
	}
	sharedAuth := filepath.Join(shared, "auth.json")
	if info, err := os.Stat(sharedAuth); err == nil {
		if !info.Mode().IsRegular() {
			return false, fmt.Errorf("credential path is not a regular file: %s", sharedAuth)
		}
		if info.Size() > 0 {
			return true, nil
		}
	} else if !os.IsNotExist(err) {
		return false, err
	}
	if _, err := os.Stat(sharedAuth + ".initialized"); err == nil {
		return false, nil
	} else if !os.IsNotExist(err) {
		return false, err
	}
	if info, err := os.Stat(filepath.Join(home, "auth.json")); err == nil {
		if !info.Mode().IsRegular() {
			return false, errors.New("staged Grok credentials are not a regular file")
		}
		if info.Size() > 0 {
			return true, nil
		}
	} else if !os.IsNotExist(err) {
		return false, err
	}
	candidate, err := newestCredential("auth.json", home)
	if err != nil || candidate == "" {
		return false, err
	}
	info, err := os.Stat(candidate)
	if err != nil {
		return false, err
	}
	return info.Mode().IsRegular() && info.Size() > 0, nil
}

func adaptAgentFrame(line []byte, plan func(uint32, ...string) []string) base.AgentAdaptResult {
	var envelope map[string]any
	if err := json.Unmarshal(line, &envelope); err != nil {
		return base.AgentAdaptResult{}
	}
	method, _ := envelope["method"].(string)
	if method == "" {
		return base.AgentAdaptResult{}
	}
	params, object := envelope["params"].(map[string]any)
	decision := ""
	if result := plan(11, method, strconv.FormatBool(object)); len(result) == 1 {
		decision = result[0]
	} else if result := plan(4, method); len(result) == 1 {
		decision = result[0]
	} else if !isGrokAuthenticate(method) && isGrokExtensionMethod(method) {
		decision = "drop"
		if isGrokSessionUpdateMethod(method) {
			decision = "update"
		}
	}
	if decision == "drop" {
		return base.AgentAdaptResult{Forward: []byte{}}
	}
	if decision != "update" && decision != "session/update" {
		return base.AgentAdaptResult{}
	}
	if !object {
		return base.AgentAdaptResult{Forward: []byte{}}
	}
	out := map[string]any{
		"jsonrpc": envelope["jsonrpc"],
		"method":  "session/update",
		"params":  params,
	}
	if id, ok := envelope["id"]; ok {
		out["id"] = id
	}
	encoded, err := json.Marshal(out)
	if err != nil {
		return base.AgentAdaptResult{}
	}
	return base.AgentAdaptResult{Forward: encoded}
}

func isGrokExtensionMethod(method string) bool {
	return strings.HasPrefix(method, "_x.ai/") || strings.HasPrefix(method, "x.ai/")
}

func isGrokAuthenticate(method string) bool {
	return method == "_x.ai/authenticate" || method == "x.ai/authenticate"
}

func isGrokSessionUpdateMethod(method string) bool {
	switch method {
	case "_x.ai/session/update", "x.ai/session/update", "_x.ai/session_notification", "x.ai/session_notification":
		return true
	}
	return strings.HasSuffix(method, "/session/update")
}
