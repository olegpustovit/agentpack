package agy

import "github.com/olegpustovit/agentpack/internal/harness"

type planCall func(uint32, ...string) []string

var nativePlan = harness.NativePlanFor(harness.Agy)

const (
	opAccountProbeArgs   uint32 = 6
	opAccountProbeStatus uint32 = 7
	opLaunch             uint32 = 8
	opPromptSteering     uint32 = 9
	opLogin              uint32 = 10
)

func nativeLaunchPlan(ctx harness.LaunchContext, plan planCall, kind string, argv []string) []string {
	mode := "normal"
	if ctx.Yolo {
		mode = "yolo"
	}
	workspace := ctx.WorkspaceRoot
	if workspace == "" && !harness.HasFlagValue(argv, "--add-dir") {
		workspace = harness.WorkspaceRoot(ctx.ProjectRoot)
	}
	return plan(opLaunch, append([]string{kind, mode, workspace}, argv...)...)
}

func nativeBool(result []string) (value, ok bool) {
	if len(result) == 1 {
		switch result[0] {
		case "1":
			return true, true
		case "0":
			return false, true
		}
	}
	return false, false
}
