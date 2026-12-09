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
	RunCrewTurn(context.Context, state.CrewAgent, func(context.Context, string, string) (string, error), runtimecrew.Binding) (runtimecrew.Result, error)
	CrewCaughtUp() bool
}

type Service struct {
	store            *state.Store
	host             Host
	memory           Memory
	builds           Builds
	mu               sync.Mutex
	active           map[string]activeTurn
	buildRepairEpoch int64
	wake             chan struct{}
}

func New(store *state.Store, host Host, startBuild func(context.Context, string, state.CrewBuild) error) *Service {
	return &Service{store: store, host: host, memory: Memory{Store: store}, builds: Builds{Store: store, Start: startBuild}, active: make(map[string]activeTurn), wake: make(chan struct{}, 1)}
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
	if name == "start_build" {
		item, launch, err := s.reserveBuild(ctx, b, input)
		if err != nil {
			return nil, err
		}
		if launch.Epoch != 0 {
			item, err = s.builds.launch(ctx, b.AccountID, item, launch)
			if err != nil {
				return nil, err
			}
		}
		return json.Marshal(item)
	}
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
	case "ask_owner", "handoff", "ask_agent":
		out, err = s.routeTool(ctx, b, name, input)
	case "update_charter":
		out, changed, err := s.updateCharter(ctx, b, input)
		if changed {
			s.markVisible(b)
		}
		return out, err
	default:
		return nil, state.ErrCrewInvalid
	}
	if err == nil && name != "recall" {
		s.markVisible(b)
	}
	return out, err
}

func (s *Service) reserveBuild(ctx context.Context, b runtimecrew.Binding, input json.RawMessage) (state.CrewItem, state.CrewBuildLaunch, error) {
	var brief state.CrewBuildBrief
	if err := json.Unmarshal(input, &brief); err != nil {
		return state.CrewItem{}, state.CrewBuildLaunch{}, state.ErrCrewInvalid
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	item, launch, err := s.store.RequestCrewBuild(ctx, b, brief)
	if err == nil {
		s.markVisible(b)
	}
	return item, launch, err
}

func (s *Service) markVisible(b runtimecrew.Binding) {
	if active, ok := s.active[b.ThreadID]; ok && active.binding == b {
		active.visible = true
		s.active[b.ThreadID] = active
	}
}

func jsonBody(v any) json.RawMessage {
	body, err := json.Marshal(v)
	if err != nil {
		panic(err)
	} // Callers supply only JSON wire types.
	return body
}

var errRuntimeUnavailable = errors.New("crew runtime unavailable")
