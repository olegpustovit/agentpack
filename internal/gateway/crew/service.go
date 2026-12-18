// Package crew owns account-scoped personal-agent conversations.
package crew

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"sync"
	"time"
	"unicode"
	"unicode/utf8"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

type Host interface {
	ForwardCrew(http.ResponseWriter, *http.Request, string)
	PickCrewHarness(context.Context, state.CrewAgent, state.CrewThread) (harness, model, reason string, err error)
	RunCrewTurn(context.Context, state.CrewAgent, string, string, func(context.Context, string, string) (string, []runtimecrew.Image, error), runtimecrew.Binding) (runtimecrew.Result, error)
	CrewCaughtUp() bool
	SteerCrewBuild(ctx context.Context, account string, build state.CrewBuild, queueID, text string) state.CrewSteer
}

type Service struct {
	Home           string
	PollInterval   time.Duration
	store          *state.Store
	host           Host
	memory         Memory
	builds         Builds
	mu             sync.Mutex
	active         map[string]activeTurn
	buildsRepaired bool
	wake           chan struct{}
}

func New(store *state.Store, host Host, startBuild func(context.Context, string, state.CrewBuild) error) *Service {
	return &Service{store: store, host: host, memory: Memory{Store: store}, builds: Builds{Store: store, Start: startBuild}, active: make(map[string]activeTurn), wake: make(chan struct{}, 1)}
}

// WithHome tells the service where agent workspaces live.
func (s *Service) WithHome(home string) *Service {
	s.Home, s.memory.Home = home, home
	return s
}

func (s *Service) signal() {
	select {
	case s.wake <- struct{}{}:
	default:
	}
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
		if launch.SessionID != "" {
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
		return nil, fmt.Errorf("%w: %w", state.ErrCrewNotFound, runtimecrew.ErrNoActiveTurn)
	}
	ctx = state.WithCrewBinding(ctx, b)
	var out json.RawMessage
	var err error
	switch name {
	case "report_progress":
		var update runtimecrew.ProgressUpdate
		if err := json.Unmarshal(input, &update); err != nil || len(update.Text) > 400 {
			return nil, state.ErrCrewInvalid
		}
		text := strings.Join(strings.Fields(update.Text), " ")
		if text == "" || utf8.RuneCountInString(text) > 100 || strings.ContainsFunc(text, unicode.IsControl) {
			return nil, state.ErrCrewInvalid
		}
		active, ok := s.active[b.ThreadID]
		if !ok || active.binding != b || active.ctx.Err() != nil {
			return nil, state.ErrCrewNotFound
		}
		if active.progress == text {
			return json.RawMessage(`{"ok":true}`), nil
		}
		if err := state.Transaction(ctx, s.store.Reader, func(tx *sql.Tx) error {
			return checkMemorySecrets(ctx, tx, b.AccountID, text)
		}); err != nil {
			return nil, err
		}
		active.progress = text
		s.active[b.ThreadID] = active
		return json.RawMessage(`{"ok":true}`), nil
	case "post_update":
		out, err = s.postUpdate(ctx, b, input)
	case "recall", "remember", "forget", "save_skill":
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

// CallSessionTool binds an authenticated session to the running Crew attempt.
func (s *Service) CallSessionTool(ctx context.Context, actor session.Actor, link session.CrewLink, name string, input json.RawMessage) (json.RawMessage, error) {
	ctx, binding, done, err := s.BindSessionTurn(ctx, actor, link)
	if err != nil {
		return nil, err
	}
	defer done()
	return s.CallCrewTool(ctx, binding, name, input)
}

// BindSessionTurn ties a tool request to the current attempt’s lifetime.
func (s *Service) BindSessionTurn(ctx context.Context, actor session.Actor, link session.CrewLink) (context.Context, runtimecrew.Binding, func(), error) {
	s.mu.Lock()
	active, ok := s.active[link.ThreadID]
	s.mu.Unlock()
	if !ok || active.ctx.Err() != nil || active.sessionID != actor.Chat || active.binding.AccountID != actor.Incarnation || active.binding.AgentID != link.AgentID {
		return nil, runtimecrew.Binding{}, nil, fmt.Errorf("%w: %w", state.ErrCrewNotFound, runtimecrew.ErrNoActiveTurn)
	}
	ctx, cancel := context.WithCancel(ctx)
	stop := context.AfterFunc(active.ctx, cancel)
	return ctx, active.binding, func() { stop(); cancel() }, nil
}
