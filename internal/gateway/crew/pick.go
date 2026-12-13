package crew

import (
	"fmt"
	"math"

	"github.com/olegpustovit/agentpack/internal/harness"
)

type Candidate struct {
	Harness  harness.Target
	Model    string
	SignedIn bool
	Headroom *float64 // nil means unknown
	Tier     float64
}

type Choice struct {
	Harness harness.Target
	Model   string
	Reason  string
}

var harnessPreference = [...]harness.Target{
	harness.Claude, harness.Codex, harness.OpenCode, harness.Cursor, harness.Grok, harness.OMP, harness.Agy,
}

func PickHarness(candidates []Candidate) (Choice, bool) {
	var choice Choice
	best := -1.0
	for _, target := range harnessPreference {
		for _, candidate := range candidates {
			if candidate.Harness != target || !candidate.SignedIn {
				continue
			}
			headroom := 0.5
			if candidate.Headroom != nil {
				headroom = *candidate.Headroom
			}
			if headroom < 0.05 {
				continue
			}
			score := candidate.Tier * (0.25 + 0.75*headroom)
			// Equal scores can differ by a rounding bit across tiers.
			if score <= best+1e-12 {
				continue
			}
			best = score
			reason := harness.DisplayName(target) + " · limits unknown"
			if candidate.Headroom != nil {
				reason = fmt.Sprintf("%s · %.0f%% left", harness.DisplayName(target), math.Round(100*headroom))
			}
			choice = Choice{Harness: target, Model: candidate.Model, Reason: reason}
		}
	}
	return choice, choice.Harness != ""
}

const (
	frontier = 1.0
	strong   = 0.8
	fast     = 0.5
)

var defaultModelTiers = map[harness.Target]float64{
	harness.Claude: strong,
	harness.Codex:  frontier,
	harness.Cursor: strong,
	harness.Grok:   strong,
	harness.Agy:    strong,
}

var modelTiers = map[string]float64{
	"opus":                frontier,
	"sonnet":              strong,
	"haiku":               fast,
	"claude-opus-4-6":     frontier,
	"claude-sonnet-4-6":   strong,
	"claude-haiku-4-5":    fast,
	"gpt-5.4":             frontier,
	"gpt-5.4-mini":        fast,
	"gpt-5.4-nano":        fast,
	"grok-4.7":            frontier,
	"grok-4.7-build-fast": fast,
	"grok-4.6":            strong,
	"grok-4.5":            strong,
}

// ModelTier estimates capability while leaving the harness to select its default model.
func ModelTier(target harness.Target, model string) float64 {
	if model == "" {
		if tier, ok := defaultModelTiers[target]; ok {
			return tier
		}
	}
	if tier, ok := modelTiers[model]; ok {
		return tier
	}
	return strong
}
