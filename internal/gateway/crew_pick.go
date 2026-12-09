package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway/crew"
	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) PickCrewHarness(ctx context.Context, agent state.CrewAgent, thread state.CrewThread) (harnessName, model, reason string, err error) {
	harnessName, model, reason = agent.Harness, agent.Model, "Agent setting"
	if thread.Harness != "" {
		harnessName, model, reason = thread.Harness, thread.Model, "Thread override"
	} else if thread.Model != "" {
		model, reason = thread.Model, "Thread override"
	}
	if harnessName != "" {
		target, err := network.HarnessTarget(harnessName)
		if err != nil {
			return "", "", "", errors.New("unknown crew harness")
		}
		entry, ok := network.AgentEntry(string(target))
		if !ok || entry.LaunchACP == nil {
			return "", "", "", errors.New("crew harness does not support ACP chats")
		}
		return string(target), model, reason, nil
	}

	limits, err := g.crewHeadroom(ctx)
	if err != nil {
		return "", "", "", err
	}
	g.agents.mu.Lock()
	var accounts []agentAccount
	if !g.agents.at.IsZero() {
		accounts = g.agents.accounts
	}
	g.agents.mu.Unlock()
	var candidates []crew.Candidate
	for _, entry := range network.Agents {
		if entry.LaunchACP == nil || entry.Login == nil {
			continue
		}
		if _, err := passiveAgentPath(entry.Target); err != nil {
			continue
		}
		name := string(entry.Target)
		signedIn := false
		for _, account := range accounts {
			if account.Harness == name {
				signedIn = account.Installed && account.SignedIn
				break
			}
		}
		if !signedIn && entry.Login.LocalSignedIn != nil {
			signedIn = entry.Login.LocalSignedIn(ctx)
		}
		if !signedIn && entry.Login.Credential != nil {
			if path := entry.Login.Credential(); path != "" && !paths.RequiresUserAccess(path) {
				if data, _, _ := readAgentCredential(path); data != nil {
					if entry.Login.ValidCredential != nil {
						signedIn = entry.Login.ValidCredential(data)
					} else {
						var credential map[string]json.RawMessage
						signedIn = json.Unmarshal(data, &credential) == nil && len(credential) > 0
					}
				}
			}
		}
		candidates = append(candidates, crew.Candidate{Harness: entry.Target, Model: model, SignedIn: signedIn,
			Headroom: limits[name], Tier: crew.ModelTier(entry.Target, model)})
	}
	choice, ok := crew.PickHarness(candidates)
	if !ok {
		return "", "", "", errors.New("no signed-in crew harness has enough capacity on this machine")
	}
	return string(choice.Harness), choice.Model, choice.Reason, nil
}

// Read local persisted snapshots, including the ones refreshed after turns.
func (g *Gateway) crewHeadroom(ctx context.Context) (map[string]*float64, error) {
	rows, err := g.store.Reader.QueryContext(ctx, "SELECT snapshot FROM limits WHERE node_id="+state.LocalNodeSQL)
	if err != nil {
		return nil, fmt.Errorf("read cached crew limits: %w", err)
	}
	defer rows.Close()
	limits := make(map[string]*float64)
	now := time.Now()
	for rows.Next() {
		var body string
		if err := rows.Scan(&body); err != nil {
			return nil, fmt.Errorf("scan cached crew limits: %w", err)
		}
		var snapshot harness.LimitSnapshot
		if err := json.Unmarshal([]byte(body), &snapshot); err != nil {
			return nil, errors.New("invalid cached crew limits")
		}
		for _, window := range snapshot.Windows {
			if window.ResetAt != nil && !window.ResetAt.After(now) {
				continue
			}
			var remaining float64
			switch {
			case window.UsedPercent != nil:
				remaining = 100 - *window.UsedPercent
			case window.RemainingPercent != nil:
				remaining = *window.RemainingPercent
			default:
				continue
			}
			headroom := math.Max(0, math.Min(100, remaining)) / 100
			if current := limits[snapshot.Harness]; current == nil || headroom < *current {
				limits[snapshot.Harness] = &headroom
			}
		}
	}
	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("read cached crew limits: %w", err)
	}
	return limits, nil
}
