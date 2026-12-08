// Package crew owns account-scoped personal-agent conversations.
package crew

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"sync"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/state"
)

type Host interface {
	CrewNode(context.Context) (string, error)
	ForwardCrew(http.ResponseWriter, *http.Request, string)
	RunCrewTurn(context.Context, state.CrewAgent, string, runtimecrew.Binding) (runtimecrew.Result, error)
	CrewCaughtUp() bool
}

type Service struct {
	store  *state.Store
	host   Host
	memory Memory
	builds Builds
	mu     sync.Mutex
	active map[string]activeTurn
	wake   chan struct{}
}

func New(store *state.Store, host Host, builds Builds) *Service {
	return &Service{store: store, host: host, memory: Memory{Store: store}, builds: builds, active: make(map[string]activeTurn), wake: make(chan struct{}, 1)}
}

func (s *Service) signal() {
	select {
	case s.wake <- struct{}{}:
	default:
	}
}

func (s *Service) writer(ctx context.Context) (local string, main state.MainState, err error) {
	local, err = s.host.CrewNode(ctx)
	if err == nil {
		main, err = s.store.Main(ctx)
	}
	if err == nil && (main.MainNode == "" || main.MainNode == local && main.Released) {
		err = state.ErrCrewUnavailable
	}
	return
}

func (s *Service) ValidateCrewTurn(ctx context.Context, b runtimecrew.Binding) bool {
	return b.Valid() && s.store.ValidateCrewBinding(ctx, b) == nil
}

func (s *Service) CallCrewTool(ctx context.Context, b runtimecrew.Binding, name string, input json.RawMessage) (json.RawMessage, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if !s.ValidateCrewTurn(ctx, b) {
		return nil, state.ErrCrewNotFound
	}
	ctx = state.WithCrewBinding(ctx, b)
	var out json.RawMessage
	var err error
	switch name {
	case "recall", "remember", "forget":
		out, err = s.memory.Call(ctx, b, name, input)
	case "start_build":
		out, err = s.builds.StartTool(ctx, b, input)
	case "ask_owner", "handoff", "ask_agent":
		out, err = s.routeTool(ctx, b, name, input)
	default:
		return nil, state.ErrCrewInvalid
	}
	if err == nil && name != "recall" {
		if active, ok := s.active[b.ThreadID]; ok && active.binding == b {
			active.visible = true
			s.active[b.ThreadID] = active
		}
	}
	return out, err
}

func jsonBody(v any) json.RawMessage {
	body, err := json.Marshal(v)
	if err != nil {
		panic(err)
	} // Callers supply only JSON wire types.
	return body
}

var errRuntimeUnavailable = errors.New("crew runtime unavailable")
