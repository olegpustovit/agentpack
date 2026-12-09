package crew

import (
	"context"
	"encoding/json"
	"math/rand/v2"
	"slices"
	"strconv"
	"strings"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

var friendlyNames = strings.Fields("Pip Juno Moss Fern Otis Ada Alfie Alma Ari Bea Birdie Bo Cleo Coco Dot Echo Finn Flora Gus Hazel Indie Iris Kit Lou Luna Mabel Milo Nell Nico Olive Ori Poppy Remy Rio Rue Sage Sid Sol Tess Wren")

// Creation runs under the same service lock as other charter changes.
func (s *Service) nameNewAgent(ctx context.Context, account string, agent *state.CrewAgent) error {
	if agent.Seed == "" {
		agent.Seed = strconv.FormatInt(rand.Int64N(1_000_000), 10)
	}
	if strings.TrimSpace(agent.Name) != "" {
		return nil
	}
	agents, err := s.store.CrewAgents(ctx, account)
	if err != nil {
		return err
	}
	taken := make(map[string]bool, len(agents))
	for _, a := range agents {
		if a.RetiredAt == 0 {
			taken[strings.ToLower(strings.TrimSpace(a.Name))] = true
		}
	}
	seed, _ := strconv.ParseInt(agent.Seed, 10, 64)
	n := int64(len(friendlyNames))
	start := (seed%n + n) % n
	for offset := range n {
		name := friendlyNames[(start+offset)%n]
		if !taken[strings.ToLower(name)] {
			agent.Name = name
			return nil
		}
	}
	for number := 2; ; number++ {
		name := friendlyNames[start] + " " + strconv.Itoa(number)
		if !taken[strings.ToLower(name)] {
			agent.Name = name
			return nil
		}
	}
}

func validateCharter(agent state.CrewAgent) error {
	_, harnessErr := network.HarnessTarget(agent.Harness)
	if agent.Harness != "" && harnessErr != nil || !(network.ChatStartOptions{Model: agent.Model}).Valid() || strings.TrimSpace(agent.Name) == "" || len(agent.Handles) > 5 ||
		len(agent.Instructions)+len(agent.Job)+len(agent.HandsOff)+len(agent.DoneWhen)+len(strings.Join(agent.Handles, ", ")) > 7<<10 {
		return state.ErrCrewInvalid
	}
	return nil
}

func (s *Service) updateCharter(ctx context.Context, b runtimecrew.Binding, input json.RawMessage) (json.RawMessage, bool, error) {
	var patch runtimecrew.CharterPatch
	if err := json.Unmarshal(input, &patch); err != nil {
		return nil, false, state.ErrCrewInvalid
	}
	agent, changed, err := s.store.UpdateCrewCharter(ctx, b, func(a *state.CrewAgent) (json.RawMessage, error) {
		var fields []string
		previous := make(map[string]any)
		for _, field := range []struct {
			name     string
			old, new *string
		}{
			{"name", &a.Name, patch.Name}, {"job", &a.Job, patch.Job}, {"instructions", &a.Instructions, patch.Instructions},
			{"hands_off", &a.HandsOff, patch.HandsOff}, {"done_when", &a.DoneWhen, patch.DoneWhen},
		} {
			if field.new != nil && *field.old != *field.new {
				previous[field.name] = *field.old
				*field.old = *field.new
				fields = append(fields, strings.ReplaceAll(field.name, "_", " "))
			}
		}
		if patch.Handles != nil && !slices.Equal(a.Handles, patch.Handles) {
			previous["handles"] = append([]string{}, a.Handles...)
			a.Handles = patch.Handles
			fields = append(fields, "handles")
		}
		if len(fields) == 0 {
			return nil, nil
		}
		if err := validateCharter(*a); err != nil {
			return nil, err
		}
		return jsonBody(map[string]any{
			"text":     boundedText(a.Name, 128) + " updated its " + strings.Join(fields, ", "),
			"agent_id": a.ID, "previous": previous,
		}), nil
	})
	if err != nil {
		return nil, false, err
	}
	return jsonBody(struct {
		Rev     int64 `json:"rev"`
		Updated bool  `json:"updated"`
	}{agent.Rev, changed}), changed, nil
}
