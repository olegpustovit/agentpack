package crew

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

const concurrentTurns = 4

type activeTurn struct {
	binding   runtimecrew.Binding
	ctx       context.Context
	cancel    context.CancelFunc
	sessionID string
	progress  string
	visible   bool
}

// cancelThread is called only with mu held. The active slot stays reserved until the runtime drains.
func (s *Service) cancelThread(thread string) {
	if active, ok := s.active[thread]; ok {
		active.cancel()
	}
}

func (s *Service) Run(ctx context.Context) {
	interval := s.PollInterval
	if interval <= 0 {
		interval = 2 * time.Second
	}
	ticker := time.NewTicker(interval)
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
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, active := range s.active {
		if !s.ValidateCrewTurn(ctx, active.binding) {
			active.cancel()
		}
	}
	if !s.host.CrewCaughtUp() {
		return
	}
	if err := s.builds.Reconcile(ctx, !s.buildsRepaired); err == nil {
		s.buildsRepaired = true
	} else {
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
			_, err := s.store.FinishCrewTurn(ctx, p.Account, p.ID, p.Attempt, state.CrewTurnExecution{Status: "interrupted", Usage: p.Usage}, time.Now())
			if err != nil && !errors.Is(err, state.ErrCrewConflict) {
				recordFailure(ctx, "interrupt_orphan", p.ID)
			}
			continue
		}
		if len(s.active) >= concurrentTurns {
			break
		}
		t, err := s.store.ClaimCrewTurn(ctx, p.Account, p.ID, time.Now())
		switch {
		case errors.Is(err, state.ErrCrewBusy):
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
		turnCtx, cancel := context.WithCancel(ctx)
		bind := runtimecrew.Binding{AccountID: p.Account, ThreadID: t.ThreadID, AgentID: t.AgentID, TurnID: t.ID, Attempt: t.Attempt}
		s.active[t.ThreadID] = activeTurn{binding: bind, ctx: turnCtx, cancel: cancel}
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
	var harness, model, reason string
	agent, err := s.store.CrewAgent(ctx, p.Account, p.AgentID)
	if err == nil {
		var thread state.CrewThread
		thread, err = s.store.CrewThread(ctx, p.Account, p.ThreadID)
		if err == nil {
			harness, model, reason, err = s.host.PickCrewHarness(ctx, agent, thread)
			if err == nil {
				result, err = s.host.RunCrewTurn(ctx, agent, harness, model, func(ctx context.Context, sessionID, actualModel string) (string, []runtimecrew.Image, error) {
					// Admit context after startup, ordered with membership and Forget.
					s.mu.Lock()
					defer s.mu.Unlock()
					prompt, receipt, err := s.prompt(ctx, p, agent)
					if err != nil {
						return "", nil, err
					}
					images, err := s.triggerImages(ctx, p)
					if err != nil {
						return "", nil, err
					}
					receipt.Harness, receipt.Model, receipt.HarnessReason = harness, actualModel, reason
					if err := s.memory.ValidateSelection(ctx, p.Account, p.ThreadID, agent.ID, receipt.MemorySelection); err != nil {
						return "", nil, err
					}
					if err := s.store.SaveCrewReceipt(ctx, b, sessionID, jsonBody(receipt)); err != nil {
						return "", nil, err
					}
					active := s.active[p.ThreadID]
					active.sessionID = sessionID
					s.active[p.ThreadID] = active
					event.Set("session_id", sessionID)
					event.Set("prompt_bytes", len(prompt))
					return prompt, images, nil
				}, b)
			}
		}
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
		// ask_owner closed the prompt. Commit only its measured usage and chat reference.
		outcome.Status = "needs_you"
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Attempt, outcome, time.Now())
	} else if err != nil {
		event.Fail(fmt.Errorf("crew turn failed: %w", err))
		outcome.Status = "failed"
		if len(current.Receipt) == 0 && harness != "" {
			outcome.Receipt = jsonBody(receipt{TurnID: p.ID, AgentID: p.AgentID, Harness: harness, Model: model, HarnessReason: reason})
		}
		if errors.Is(ctx.Err(), context.Canceled) {
			outcome.Status = "interrupted"
		}
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Attempt, outcome, time.Now())
	} else if strings.TrimSpace(result.Message) == "" {
		_, err = s.store.FinishCrewTurn(commit, p.Account, p.ID, p.Attempt, outcome, time.Now())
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
		_, err = s.store.FinishCrewTurnAndAppend(commit, p.Account, p.ID, p.Attempt, outcome, time.Now(), item)
	}
	if err != nil && !errors.Is(err, state.ErrCrewThreadOffline) && !errors.Is(err, state.ErrCrewConflict) {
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

// triggerImages are the files the owner attached to the message that started this turn.
// shortcut: images on earlier messages reach only the turn they started; send them again to show another agent.
func (s *Service) triggerImages(ctx context.Context, p state.CrewPendingTurn) ([]runtimecrew.Image, error) {
	trigger, err := s.store.CrewItem(ctx, p.Account, p.ThreadID, p.TriggerSeq)
	if err != nil || trigger.AuthorKind != "owner" || trigger.Kind != "message" {
		return nil, err
	}
	var body struct {
		Images []runtimecrew.Image `json:"images"`
	}
	_ = json.Unmarshal(trigger.Body, &body)
	return body.Images, nil
}
