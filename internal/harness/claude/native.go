package claude

import (
	"strconv"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

type planCall func(uint32, ...string) []string

var nativePlan = base.NativePlanFor(base.Claude)

const (
	opTerminal uint32 = 4 + iota
	opLogin
	opACPTools
	opACPEnv
	opAuth
	opACPPlugins
	opTerminalSession
	opACPBootstrap
)

var goTerminalSession = [...]string{
	"--resume", "5",
	"UserPromptSubmit", "", "working",
	"PostToolUse", "*", "working",
	"Notification", "permission_prompt", "needs_you",
	"Stop", "", "idle",
}

func terminalSessionPlan(plan planCall) ([]string, int) {
	fields := plan(opTerminalSession)
	if len(fields) == len(goTerminalSession) && fields[0] != "" {
		if timeout, err := strconv.Atoi(fields[1]); err == nil && timeout > 0 {
			return fields, timeout
		}
	}
	return goTerminalSession[:], 5
}

func terminalArgs(ctx base.LaunchContext, plugins []string, settings string, plan planCall) []string {
	input := []string{strconv.FormatBool(ctx.Yolo), strconv.Itoa(len(plugins))}
	input = append(input, plugins...)
	input = append(input, ctx.Arguments...)
	// Inline settings avoid a project-dependent credential namespace and stay in the host.
	if result := plan(opTerminal, input...); len(result) >= 3 && result[0] == "plan" && result[1] == "--settings" && result[2] == "" {
		result[2] = settings
		return result[1:]
	}
	flags := plan(1)
	if len(flags) != 3 {
		flags = []string{"--dangerously-skip-permissions", "--settings", "--plugin-dir"}
	}
	args := []string{flags[1], settings}
	for _, plugin := range plugins {
		args = append(args, flags[2], plugin)
	}
	userArgs := ctx.Arguments
	if ctx.Yolo {
		userArgs = base.PrependOnce(userArgs, flags[0])
	}
	return append(args, userArgs...)
}
