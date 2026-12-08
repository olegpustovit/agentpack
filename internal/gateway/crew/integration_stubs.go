package crew

import (
	"context"
	"encoding/json"
	"net/http"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Temporary wave-two integration stubs. Remove when the builds and wakes land.
type Builds struct{ Store *state.Store }

func (Builds) StartTool(context.Context, runtimecrew.Binding, json.RawMessage) (json.RawMessage, error) {
	return nil, state.ErrCrewUnavailable
}
func (Builds) Answer(context.Context, string, string, int64, string, string) (state.CrewItem, error) {
	return state.CrewItem{}, state.ErrCrewNotFound
}
func (Builds) Reconcile(context.Context) error { return nil }

type WakeScheduler struct{}

func (*WakeScheduler) Run(ctx context.Context)                         { <-ctx.Done() }
func (*WakeScheduler) Handler(func(*http.Request) string) http.Handler { return http.NotFoundHandler() }
func (*WakeScheduler) OnSessionChange(context.Context, string, string) {}
