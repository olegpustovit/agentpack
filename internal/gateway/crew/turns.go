package crew

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"sync"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

const concurrentTurns = 4

type activeTurn struct {
	binding runtimecrew.Binding
	cancel  context.CancelFunc
	visible bool
}

func supportedAgent(a state.CrewAgent) bool {
	return (a.Harness == "" || runtimecrew.Supported(a.Harness)) && (a.Model == "" || strings.TrimSpace(a.Model) != "")
}

// cancelThread is called only with mu held. The active slot stays reserved until the runtime drains.
func (s *Service) cancelThread(thread string) {
	if active, ok := s.active[thread]; ok {
		active.cancel()
	}
}

func (s *Service) Run(ctx context.Context) {
	ticker := time.NewTicker(2 * time.Second)
	defer ticker.Stop()
	var turns sync.WaitGroup
	defer turns.Wait()
	for ctx.Err() == nil {
		s.dispatch(ctx, &turns)
		select {
		case <-ctx.Done():
			return
		case <-s.wake:
		case <-ticker.C:
		}
	}
}

func (s *Service) dispatch(ctx context.Context, turns *sync.WaitGroup) {
	local, main, err := s.writer(ctx)
	if err != nil && !errors.Is(err, state.ErrCrewUnavailable) {
		recordFailure(ctx, "resolve_writer", "")
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err != nil || local != main.MainNode {
		for _, active := range s.active {
			active.cancel()
		}
		return
	}
	for _, active := range s.active {
		if !s.ValidateCrewTurn(ctx, active.binding) {
			active.cancel()
		}
	}
	if !s.host.CrewCaughtUp() {
		return
	}
	authority, err := s.store.ClaimCrewAuthority(ctx, main.Epoch)
	if errors.Is(err, state.ErrCrewUnavailable) {
		return
	}
	if err != nil {
		recordFailure(ctx, "claim_writer", "")
		return
	}
	if err := s.builds.Reconcile(ctx, s.buildRepairEpoch != authority.Epoch); err == nil {
		s.buildRepairEpoch = authority.Epoch
	} else if !errors.Is(err, state.ErrCrewUnavailable) {
		recordFailure(ctx, "reconcile_builds", "")
	}
	pending, err := s.store.CrewPendingTurns(ctx)
	if err != nil {
		recordFailure(ctx, "read_queue", "")
		return
	}
	for _, p := range pending {
		if _, ok := s.active[p.ThreadID]; ok {
			continue
		}
		if p.Status == "running" {
			// A previous dispatcher may have sent a prompt. Replaying could duplicate its effects.
			_, err := s.store.FinishCrewTurn(ctx, p.Account, p.ID, authority.Epoch, p.Attempt, state.CrewTurnExecution{Status: "interrupted", Usage: p.Usage}, time.Now())
			if err != nil && !errors.Is(err, state.ErrCrewConflict) {
				recordFailure(ctx, "interrupt_orphan", p.ID)
			}
			continue
		}
		if len(s.active) >= concurrentTurns {
			break
		}
		t, err := s.store.ClaimCrewTurn(ctx, p.Account, p.ID, authority.Epoch, time.Now())
		switch {
		case errors.Is(err, state.ErrCrewBusy), errors.Is(err, state.ErrCrewBudget):
			continue
		case errors.Is(err, state.ErrCrewConflict), errors.Is(err, state.ErrCrewNotFound):
			if err := s.store.CancelCrewQueued(ctx, p.Account, p.ID); err != nil && !errors.Is(err, state.ErrCrewNotFound) {
				recordFailure(ctx, "cancel_unroutable", p.ID)
			}
			continue
		case err != nil:
			recordFailure(ctx, "claim_turn", p.ID)
			return
		}
		p.CrewTurn = t
		turnCtx, cancel := context.WithTimeout(ctx, 5*time.Minute)
		bind := runtimecrew.Binding{AccountID: p.Account, ThreadID: t.ThreadID, AgentID: t.AgentID, TurnID: t.ID, Attempt: t.Attempt}
		s.active[t.ThreadID] = activeTurn{binding: bind, cancel: cancel}
		turns.Add(1)
		obs.Go("crew.turn", func() { defer turns.Done(); defer cancel(); s.execute(turnCtx, p, bind) })
	}
}

func (s *Service) execute(ctx context.Context, p state.CrewPendingTurn, b runtimecrew.Binding) {
	ctx, event := obs.Start(ctx, "crew", "turn")
	defer event.End()
	event.Set("turn_id", p.ID)
	event.Set("attempt", p.Attempt)
	var result runtimecrew.Result
	step := "charter"
	agent, err := s.store.CrewAgent(ctx, p.Account, p.AgentID)
	if err == nil && !supportedAgent(agent) {
		err = errRuntimeUnavailable
	}
	if err == nil {
		step = "launch"
		result, err = s.host.RunCrewTurn(ctx, agent, func(ctx context.Context, harness, model string) (string, error) {
			// Admitting the prompt under the mutation lock orders its context with membership and Forget.
			s.mu.Lock()
			defer s.mu.Unlock()
			prompt, receipt, err := s.prompt(ctx, p, agent)
			if err != nil {
				return "", err
			}
			receipt.Harness, receipt.Model = harness, model
			if err := s.memory.ValidateSelection(ctx, p.Account, p.ThreadID, agent.ID, receipt.MemorySelection); err != nil {
				return "", err
			}
			if err := s.store.SaveCrewReceipt(ctx, b, jsonBody(receipt)); err != nil {
				return "", err
			}
			event.Set("prompt_bytes", len(prompt))
			return prompt, nil
		}, b)
	}

	// Let a canceled launch drain before admitting another turn in the same thread.
	s.mu.Lock()
	defer s.mu.Unlock()
	defer s.signal()
	active := s.active[p.ThreadID]
	delete(s.active, p.ThreadID)
	commit, done := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer done()
	current, readErr := s.store.CrewTurn(commit, p.Account, p.ID)
	if readErr != nil {
		event.Fail(errors.New("read crew turn for commit"))
		return
	}
	if current.Status != "running" && current.Status != "needs_you" {
		return
	}
	outcome := state.CrewTurnExecution{Status: "completed", SessionID: result.SessionID, Usage: state.CrewTurnUsage(result.Usage), Visible: active.visible}
	if current.Status == "needs_you" {
		// ask_owner closed the prompt. Commit only its measured usage and scratch reference.
		outcome.Status = "needs_you"
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Epoch, p.Attempt, outcome, time.Now())
	} else if err != nil {
		event.Set("step", step)
		event.Fail(errors.New("crew turn failed"))
		outcome.Status = "failed"
		if errors.Is(ctx.Err(), context.Canceled) {
			outcome.Status = "interrupted"
		}
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Epoch, p.Attempt, outcome, time.Now())
	} else if strings.TrimSpace(result.Message) == "" {
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Epoch, p.Attempt, outcome, time.Now())
	} else {
		var to []string
		trigger, readErr := s.store.CrewItem(commit, p.Account, p.ThreadID, p.TriggerSeq)
		if readErr != nil {
			event.Fail(errors.New("read crew trigger for commit"))
			return
		}
		var req transfer
		if trigger.Kind == "handoff" && json.Unmarshal(trigger.Body, &req) == nil && req.Mode == "ask_agent" && req.From != "" {
			to = []string{req.From}
			result.Message = boundedText(result.Message, 4<<10)
		}
		body := jsonBody(map[string]string{"text": result.Message, "turn_id": p.ID})
		if len(body) > 64<<10 {
			body = jsonBody(map[string]string{"text": boundedText(result.Message, 10<<10), "turn_id": p.ID})
		}
		item := state.CrewItem{Kind: "message", Body: body, To: to, ReplyTo: p.TriggerSeq, OpID: "final:" + p.ID}
		_, err = s.store.FinishCrewTurnAndAppend(commit, p.Account, p.ID, p.Epoch, p.Attempt, outcome, time.Now(), item)
	}
	if err != nil && !errors.Is(err, state.ErrCrewUnavailable) && !errors.Is(err, state.ErrCrewConflict) {
		event.Fail(errors.New("commit crew outcome"))
	}
}

func recordFailure(ctx context.Context, operation, id string) {
	_, e := obs.Start(ctx, "crew", operation)
	defer e.End()
	if id != "" {
		e.Set("turn_id", id)
	}
	e.Fail(errors.New("crew operation failed"))
}
