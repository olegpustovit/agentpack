package agy

import (
	"bytes"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/Masterminds/semver/v3"
	base "github.com/olegpustovit/agentpack/internal/harness"
)

// Antigravity's background-task wakeups stream session/update notifications with no
// session/prompt RPC and no idle signal; each model step ends with usage_update, and
// a final reply leaves it quiet (a tool-calling step follows with tool_call right away).
const unpromptedUsageSettle = 2 * time.Second

// Antigravity 1.5.0 added native ACP mid-turn steering by sending another session/prompt while a
// turn is running (https://antigravity.google/docs/ide/extensions/acp).
const antigravityACPServerName = "Antigravity ACP Server"

var minPromptSteerVersion = semver.MustParse("1.5.0")

func acpArguments(codeMode bool) []string {
	if codeMode {
		return []string{"acp", "--agent", codeModeAgent}
	}
	return []string{"acp"}
}

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	ctx.Arguments = acpArguments(ctx.CodeMode)
	command, finish, err := launch(ctx)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	return base.ACPLaunch{
		Cmd:                    command,
		Finish:                 finish,
		AdaptAgent:             adaptAgentLine,
		ClientPermissionBypass: true,
		UnpromptedUsageSettle:  unpromptedUsageSettle,
		PromptSteers:           supportsPromptSteering,
	}, nil
}

func nativeACPLaunch(ctx base.LaunchContext, plan planCall) (base.ACPLaunch, error) {
	kind := "acp"
	if ctx.CodeMode {
		kind = "code-acp"
	}
	var result base.ACPLaunch
	var err error
	fields := nativeLaunchPlan(ctx, plan, kind, nil)
	if len(fields) >= 4 && fields[0] == "plan" {
		bypass, parseBypass := strconv.ParseBool(fields[1])
		settle, parseSettle := time.ParseDuration(fields[2])
		if parseBypass == nil && parseSettle == nil && settle > 0 {
			result.Cmd, result.Finish, err = launchCommand(fields[3:])
			result.ClientPermissionBypass = bypass
			result.UnpromptedUsageSettle = settle
		}
	}
	if result.Cmd == nil && err == nil {
		result, err = acpLaunch(ctx)
	}
	if err != nil {
		return base.ACPLaunch{}, err
	}
	result.AdaptAgent = func(line []byte) base.AgentAdaptResult { return adaptAgentLineWithPlan(line, plan) }
	result.PromptSteers = func(info base.ACPInitializeInfo) bool { return promptSteering(info, plan) }
	return result, nil
}

// Antigravity reports a spent quota as the turn's only message and then ends the turn normally.
var quotaMessage = regexp.MustCompile(`^\s*⚠\s*Individual quota reached`)

func adaptAgentLine(line []byte) base.AgentAdaptResult {
	return adaptAgentLineWithPlan(line, nil)
}

func adaptAgentLineWithPlan(line []byte, plan planCall) base.AgentAdaptResult {
	if !bytes.Contains(line, []byte("quota reached")) {
		return base.AgentAdaptResult{}
	}
	text, ok := base.AgentMessageText(line)
	if !ok {
		return base.AgentAdaptResult{}
	}
	var decision []string
	if plan != nil {
		decision = plan(5, text)
	}
	if native, ok := nativeBool(decision); (ok && native) || (!ok && quotaMessage.MatchString(text)) {
		return base.AgentAdaptResult{Log: []base.LogKind{base.TurnFailedNotice("Antigravity quota reached", strings.TrimSpace(text))}}
	}
	return base.AgentAdaptResult{}
}

func supportsPromptSteering(info base.ACPInitializeInfo) bool {
	return promptSteering(info, nil)
}

func promptSteering(info base.ACPInitializeInfo, plan planCall) bool {
	version, err := semver.NewVersion(strings.TrimPrefix(strings.TrimSpace(info.AgentVersion), "v"))
	if err != nil {
		return false
	}
	_, antigravityMeta := info.CapabilitiesMeta["antigravity"]
	if plan != nil {
		decision := plan(opPromptSteering, info.AgentName, strconv.FormatBool(antigravityMeta),
			strconv.FormatUint(version.Major(), 10), strconv.FormatUint(version.Minor(), 10),
			strconv.FormatUint(version.Patch(), 10), strconv.FormatBool(version.Prerelease() != ""))
		if enabled, ok := nativeBool(decision); ok {
			return enabled
		}
	}
	return (info.AgentName == antigravityACPServerName || antigravityMeta) && !version.LessThan(minPromptSteerVersion)
}

// codeModeAgent is the staged main agent a code mode chat runs as. Its tools allowlist leaves
// Antigravity's own file, shell and subagent tools out; read_file stays because Antigravity keeps
// MCP tool schemas in files and reaches them through call_mcp_tool. Only the agentpack server is
// allowed, so package MCP servers are reached from scripts (verified on agy with ACP on gigacomp).
const codeModeAgent = "agentpack-code-mode"

const codeModeAgentFile = `---
name: ` + codeModeAgent + `
description: Acts only through agentpack's execute scripts.
tools: [read_file, search_web, ask_question, update_steps, manage_task]
mcpServers: [{name: agentpack}]
mainAgent: true
subagent: false
hidden: true
---
`
