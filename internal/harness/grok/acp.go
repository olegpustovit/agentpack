package grok

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

// Grok's ACP agent needs an existing login; the worker authenticates with the advertised "grok.com" method.
func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	args := nativePlan(3)
	if len(args) != 3 {
		args = []string{"agent", "stdio", "grok.com"}
	}
	ctx.Arguments = args[:2]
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
	command, finish, err := launch(ctx)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	launch := base.ACPLaunch{Cmd: command, Finish: finish, AdaptAgent: adaptAgentLine, AuthenticateMethodID: args[2]}
	if ctx.CodeMode {
		launch.Rewrite, launch.Refuse = withCodeModeProfile, refuseOtherMCP
	}
	return launch, nil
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
func refuseOtherMCP(_ string, rawInput any) bool {
	input, _ := rawInput.(map[string]any)
	name, _ := input["tool_name"].(string)
	return strings.Contains(name, "__") && !strings.HasPrefix(name, "agentpack__")
}

// withCodeModeProfile adds codeModeProfile to the requests that pick a session's agent.
func withCodeModeProfile(line []byte) []byte {
	return rewriteClientFrame(line, nativePlan)
}

func rewriteClientFrame(line []byte, plan func(uint32, ...string) []string) []byte {
	if result := plan(7, string(line)); len(result) == 1 {
		switch {
		case result[0] == "unchanged":
			return line
		case strings.HasPrefix(result[0], "{"):
			return []byte(result[0])
		}
	}
	var envelope map[string]any
	if json.Unmarshal(line, &envelope) != nil {
		return line
	}
	method, _ := envelope["method"].(string)
	if result := plan(5, method); len(result) == 1 {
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
	meta["agentProfile"] = codeModeProfile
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

func adaptAgentLine(line []byte) base.AgentAdaptResult {
	return adaptAgentFrame(line, nativePlan)
}

func adaptAgentFrame(line []byte, plan func(uint32, ...string) []string) base.AgentAdaptResult {
	if result := plan(6, string(line)); len(result) == 1 {
		switch {
		case result[0] == "unchanged":
			return base.AgentAdaptResult{}
		case result[0] == "drop":
			return base.AgentAdaptResult{Forward: []byte{}}
		case strings.HasPrefix(result[0], "{"):
			return base.AgentAdaptResult{Forward: []byte(result[0])}
		}
	}
	var envelope map[string]any
	if err := json.Unmarshal(line, &envelope); err != nil {
		return base.AgentAdaptResult{}
	}
	method, _ := envelope["method"].(string)
	if method == "" {
		return base.AgentAdaptResult{}
	}
	decision := ""
	if result := plan(4, method); len(result) == 1 {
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
	if decision != "update" {
		return base.AgentAdaptResult{}
	}
	params, ok := envelope["params"].(map[string]any)
	if !ok {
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
