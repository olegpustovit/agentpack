package codex

import (
	"strconv"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

type planCall func(uint32, ...string) []string

var nativePlan = base.NativePlanFor(base.Codex)

const (
	opTerminal uint32 = 4 + iota
	opLogin
	opACP
	opRetry
	opCatalog
	opAuthExit
	opRolloutRepair
	opLimits
	opACPBootstrap
	opRenderAgent
)

func terminalPlan(ctx base.LaunchContext, plan planCall) (args []string, isolatedLogin bool, homeVariable string) {
	input := append([]string{strconv.FormatBool(ctx.Yolo)}, ctx.Arguments...)
	if result := plan(opTerminal, input...); len(result) >= 3 && result[0] == "plan" && (result[1] == "login" || result[1] == "normal") {
		return result[3:], result[1] == "login", result[2]
	}
	args = append([]string(nil), ctx.Arguments...)
	if ctx.Yolo {
		const flag = "--dangerously-bypass-approvals-and-sandbox"
		switch approvalFlagPosition(args, plan) {
		case "before":
			args = append([]string{flag}, args...)
		case "after":
			args = append(args[:1], append([]string{flag}, args[1:]...)...)
		}
	}
	return args, isCodexLogin(args), "CODEX_HOME="
}

type acpBootstrap struct {
	packageSpec           string
	queuesPrompts, steers bool
	policy                []string
}

func acpBootstrapPlan(ctx base.LaunchContext, plan planCall) acpBootstrap {
	replace, codeMode := strconv.FormatBool(ctx.ReplaceSubagents), strconv.FormatBool(ctx.CodeMode)
	// Go preflight verifies the adapter at the registered package pin.
	if fields := plan(opACPBootstrap, replace, codeMode); len(fields) == 9 && fields[0] == codexACPPackage {
		queuesPrompts, queueErr := strconv.ParseBool(fields[1])
		steers, steerErr := strconv.ParseBool(fields[2])
		if queueErr == nil && steerErr == nil {
			return acpBootstrap{packageSpec: fields[0], queuesPrompts: queuesPrompts, steers: steers, policy: fields[3:]}
		}
	}
	policy := plan(opACP, replace, codeMode)
	if len(policy) != 6 {
		policy = []string{"CODEX_HOME=", "CODEX_CONFIG=", "", "", "mcp_servers.", ".enabled"}
		if ctx.ReplaceSubagents {
			policy[2] = "agents.enabled"
		}
		if ctx.CodeMode {
			policy[3] = "model_catalog_json"
		}
	}
	// codex-acp serializes session/prompt behind the turn and accepts _session/steering during it.
	return acpBootstrap{packageSpec: codexACPPackage, steers: true, policy: policy}
}
