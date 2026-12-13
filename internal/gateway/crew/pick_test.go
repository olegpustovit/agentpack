package crew

import (
	"testing"

	"github.com/olegpustovit/agentpack/internal/harness"
)

func TestPickHarness(t *testing.T) {
	for _, tt := range []struct {
		name       string
		candidates []Candidate
		want       Choice
	}{
		{"capability and headroom", []Candidate{
			{Harness: harness.Claude, SignedIn: true, Headroom: new(0.75), Tier: fast},
			{Harness: harness.Codex, Model: "gpt-5.4", SignedIn: true, Headroom: new(0.62), Tier: frontier},
			{Harness: harness.Cursor, SignedIn: true, Headroom: new(0.75), Tier: strong},
		}, Choice{harness.Codex, "gpt-5.4", "Codex · 62% left"}},
		{"preference breaks ties regardless of input order", []Candidate{
			{Harness: harness.Codex, SignedIn: true, Headroom: new(0.50), Tier: strong},
			{Harness: harness.Claude, SignedIn: true, Tier: strong},
		}, Choice{harness.Claude, "", "Claude Code · limits unknown"}},
		{"unknown counts as half", []Candidate{
			{Harness: harness.Grok, SignedIn: true, Headroom: new(0.61), Tier: strong},
			{Harness: harness.Codex, SignedIn: true, Tier: frontier},
		}, Choice{harness.Codex, "", "Codex · limits unknown"}},
		{"exactly five percent remains eligible", []Candidate{
			{Harness: harness.Claude, SignedIn: true, Headroom: new(0.049), Tier: frontier},
			{Harness: harness.Codex, SignedIn: false, Headroom: new(1.0), Tier: frontier},
			{Harness: harness.OMP, SignedIn: true, Headroom: new(0.05), Tier: strong},
		}, Choice{harness.OMP, "", "Oh My Pi · 5% left"}},
		{"no eligible harness", []Candidate{
			{Harness: harness.Claude, SignedIn: true, Headroom: new(0.02), Tier: frontier},
			{Harness: harness.Codex, SignedIn: false, Tier: frontier},
		}, Choice{}},
	} {
		t.Run(tt.name, func(t *testing.T) {
			got, ok := PickHarness(tt.candidates)
			if got != tt.want || ok != (tt.want.Harness != "") {
				t.Fatalf("got %+v, %v, want %+v", got, ok, tt.want)
			}
		})
	}
}

func TestModelTier(t *testing.T) {
	for _, tt := range []struct {
		model string
		want  float64
	}{
		{"", frontier}, {"gpt-5.4", frontier}, {"gpt-5.4-mini", fast}, {"unknown", strong},
	} {
		if got := ModelTier(harness.Codex, tt.model); got != tt.want {
			t.Errorf("model %q got %v, want %v", tt.model, got, tt.want)
		}
	}
	for _, tt := range []struct {
		model string
		want  float64
	}{
		{"grok-4.7", frontier}, {"grok-4.7-build-fast", fast}, {"grok-4.6", strong}, {"grok-4.5", strong}, {"grok-4", strong},
	} {
		if got := ModelTier(harness.Grok, tt.model); got != tt.want {
			t.Errorf("grok model %q got %v, want %v", tt.model, got, tt.want)
		}
	}
}
