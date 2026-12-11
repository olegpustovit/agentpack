package mcp

import (
	"errors"
	"fmt"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestCrewToolErrorsAreDistinctAndPrivate(t *testing.T) {
	seen := map[string]bool{}
	for _, err := range []error{
		fmt.Errorf("%w: %w", state.ErrCrewNotFound, crew.ErrNoActiveTurn), state.ErrCrewBuildsOff,
		fmt.Errorf("wrapped: %w", state.ErrCrewBuildScope), state.ErrCrewNoCheckout, state.ErrCrewBusy,
	} {
		msg := crewToolError(err).Error()
		if seen[msg] || strings.Contains(msg, "outside an active turn") {
			t.Fatalf("message %q is not distinct", msg)
		}
		seen[msg] = true
	}
	if got := crewToolError(errors.New("secret path /home/x")).Error(); strings.Contains(got, "secret") {
		t.Fatalf("private text leaked: %q", got)
	}
}
