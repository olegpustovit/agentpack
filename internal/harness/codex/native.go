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

func acpPolicy(ctx base.LaunchContext, plan planCall) []string {
	if fields := plan(opACP, strconv.FormatBool(ctx.ReplaceSubagents), strconv.FormatBool(ctx.CodeMode)); len(fields) == 6 {
		return fields
	}
	fields := []string{"CODEX_HOME=", "CODEX_CONFIG=", "", "", "mcp_servers.", ".enabled"}
	if ctx.ReplaceSubagents {
		fields[2] = "agents.enabled"
	}
	if ctx.CodeMode {
		fields[3] = "model_catalog_json"
	}
	return fields
}
