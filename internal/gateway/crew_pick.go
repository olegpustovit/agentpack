package gateway

import (
	"context"
	"errors"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) PickCrewHarness(ctx context.Context, agent state.CrewAgent, _ state.CrewThread) (string, string, string, error) {
	if agent.Harness != "" {
		return agent.Harness, agent.Model, "agent setting", nil
	}
	for _, name := range []string{"claude", "codex"} {
		entry, ok := network.AgentEntry(name)
		if ok && entry.Login != nil && entry.Login.Account(ctx).SignedIn {
			return name, agent.Model, "signed in", nil
		}
	}
	return "", "", "", errors.New("no crew harness is signed in")
}
