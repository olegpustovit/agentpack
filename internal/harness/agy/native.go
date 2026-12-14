package agy

import "github.com/olegpustovit/agentpack/internal/harness"

var nativePlan = harness.NativePlanFor(harness.Agy)

const (
	opAccountProbeArgs   uint32 = 6
	opAccountProbeStatus uint32 = 7
)
