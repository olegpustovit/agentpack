package agy

import (
	"bytes"
	"os/exec"
	"regexp"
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
	return launchACP(ctx, acpArguments(ctx.CodeMode), launch, adaptAgentLine)
}

func launchACP(ctx base.LaunchContext, args []string, launch func(base.LaunchContext) (*exec.Cmd, func() error, error), adapt func([]byte) base.AgentAdaptResult) (base.ACPLaunch, error) {
	ctx.Arguments = args
	command, finish, err := launch(ctx)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	return base.ACPLaunch{
		Cmd:                    command,
		Finish:                 finish,
		AdaptAgent:             adapt,
		ClientPermissionBypass: true,
		UnpromptedUsageSettle:  unpromptedUsageSettle,
		PromptSteers:           supportsPromptSteering,
	}, nil
}

// Antigravity reports a spent quota as the turn's only message and then ends the turn normally.
var quotaMessage = regexp.MustCompile(`^\s*⚠\s*Individual quota reached`)

func adaptAgentLine(line []byte) base.AgentAdaptResult {
	if !bytes.Contains(line, []byte("quota reached")) {
		return base.AgentAdaptResult{}
	}
	if text, ok := base.AgentMessageText(line); ok && quotaMessage.MatchString(text) {
		return base.AgentAdaptResult{Log: []base.LogKind{base.TurnFailedNotice("Antigravity quota reached", strings.TrimSpace(text))}}
	}
	return base.AgentAdaptResult{}
}

func adaptNativeAgentLine(line []byte) base.AgentAdaptResult {
	if !bytes.Contains(line, []byte("quota reached")) {
		return base.AgentAdaptResult{}
	}
	text, ok := base.AgentMessageText(line)
	if !ok {
		return base.AgentAdaptResult{}
	}
	decision := nativePlan(5, text)
	if len(decision) != 1 {
		return adaptAgentLine(line)
	}
	if decision[0] == "0" {
		return base.AgentAdaptResult{}
	}
	return base.AgentAdaptResult{Log: []base.LogKind{base.TurnFailedNotice("Antigravity quota reached", strings.TrimSpace(text))}}
}

func supportsPromptSteering(info base.ACPInitializeInfo) bool {
	if info.AgentName != antigravityACPServerName && !hasAntigravityMeta(info.CapabilitiesMeta) {
		return false
	}
	version, err := semver.NewVersion(strings.TrimPrefix(strings.TrimSpace(info.AgentVersion), "v"))
	if err != nil {
		return false
	}
	return !version.LessThan(minPromptSteerVersion)
}

func hasAntigravityMeta(meta map[string]any) bool {
	if meta == nil {
		return false
	}
	_, ok := meta["antigravity"]
	return ok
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
