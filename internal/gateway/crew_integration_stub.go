package gateway

import "github.com/olegpustovit/agentpack/internal/gateway/crew"

// Temporary until the wakes lane supplies the scheduler composition.
func (g *Gateway) crewWakeScheduler() *crew.WakeScheduler { return &crew.WakeScheduler{} }
