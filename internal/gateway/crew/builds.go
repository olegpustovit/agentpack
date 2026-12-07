package crew

import (
	"context"
	"encoding/json"
	"errors"
	"strings"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

// ErrBuildRejected means the target confirmed it did not claim the session.
var ErrBuildRejected = errors.New("build start refused by target")

type Builds struct {
	Store *state.Store
	Start func(context.Context, string, state.CrewBuild) error
}

func (b Builds) StartTool(ctx context.Context, binding runtimecrew.Binding, input json.RawMessage) (json.RawMessage, error) {
	var brief state.CrewBuildBrief
	if err := json.Unmarshal(input, &brief); err != nil {
		return nil, state.ErrCrewInvalid
	}
	item, build, launch, err := b.Store.RequestCrewBuild(ctx, binding, brief)
	if err != nil {
		return nil, err
	}
	if launch {
		item, err = b.launch(ctx, binding.AccountID, item, build, false)
		if err != nil {
			return nil, err
		}
	}
	return json.Marshal(item)
}

func (b Builds) Answer(ctx context.Context, account, thread string, seq int64, opID, value string) (state.CrewItem, error) {
	item, build, launch, err := b.Store.AnswerCrewBuild(ctx, account, thread, seq, opID, value)
	if err != nil || !launch {
		return item, err
	}
	return b.launch(ctx, account, item, build, strings.EqualFold(strings.TrimSpace(value), "retry"))
}

func (b Builds) launch(ctx context.Context, account string, item state.CrewItem, build state.CrewBuild, retry bool) (state.CrewItem, error) {
	ctx, event := obs.Start(ctx, "crew", "start_build")
	defer event.End()
	event.Set("session_id", build.SessionID)
	status := "starting"
	if err := b.Start(ctx, account, build); err != nil {
		// Transport and target errors may carry private data. Record only the outcome.
		if retry || !errors.Is(err, ErrBuildRejected) {
			event.Fail(errors.New("build start outcome unknown"))
			return item, nil
		}
		event.Fail(ErrBuildRejected)
		status = "failed"
	}
	item, err := b.Store.UpdateCrewBuildStart(ctx, state.CrewBuildRef{Account: account, Thread: item.ThreadID, Seq: item.Seq}, status)
	if err != nil {
		event.Fail(errors.New("build start state unavailable"))
	}
	return item, err
}

func (b Builds) Reconcile(ctx context.Context) error {
	refs, err := b.Store.CrewBuildsToReconcile(ctx)
	if err != nil {
		return err
	}
	var failures []error
	for _, ref := range refs {
		if err := b.Store.ReconcileCrewBuild(ctx, ref); err != nil {
			failures = append(failures, err)
		}
	}
	return errors.Join(failures...)
}
