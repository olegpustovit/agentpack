package crew

import (
	"context"
	"encoding/json"
	"errors"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

// ErrBuildRejected means the target confirmed it did not claim the session.
var ErrBuildRejected = errors.New("build start refused by target")

const buildLaunchTimeout = 10 * time.Second

type Builds struct {
	Store    *state.Store
	Start    func(context.Context, string, state.CrewBuild) error
	inFlight sync.Map
}

func (b *Builds) Answer(ctx context.Context, account, thread string, seq int64, opID, value string) (state.CrewItem, error) {
	item, launch, err := b.Store.AnswerCrewBuild(ctx, account, thread, seq, opID, value)
	if err != nil || launch.Epoch == 0 {
		return item, err
	}
	return b.launch(ctx, account, item, launch)
}

func (b *Builds) launch(ctx context.Context, account string, item state.CrewItem, launch state.CrewBuildLaunch) (state.CrewItem, error) {
	if _, running := b.inFlight.LoadOrStore(launch.SessionID, struct{}{}); running {
		return item, nil
	}
	defer b.inFlight.Delete(launch.SessionID)
	ctx, event := obs.Start(ctx, "crew", "start_build")
	defer event.End()
	event.Set("session_id", launch.SessionID)
	status := "starting"
	authority, err := b.Store.ActiveCrewAuthority(ctx)
	if err != nil || authority.Epoch != launch.Epoch {
		event.Fail(errors.New("build authority unavailable"))
		return item, state.ErrCrewUnavailable
	}
	current, err := b.Store.CrewItem(ctx, account, item.ThreadID, item.Seq)
	if err != nil {
		event.Fail(errors.New("build reservation unavailable"))
		return item, err
	}
	var reserved state.CrewBuild
	if err := json.Unmarshal(current.Body, &reserved); err != nil {
		event.Fail(errors.New("invalid build reservation"))
		return item, err
	}
	if reserved.State != "unknown" {
		return current, nil
	}
	rpc, cancel := context.WithTimeout(ctx, buildLaunchTimeout)
	err = b.Start(rpc, account, launch.CrewBuild)
	cancel()
	if err != nil {
		// Transport and target errors may carry private data. Record only the outcome.
		if launch.Replay || !errors.Is(err, ErrBuildRejected) {
			event.Fail(errors.New("build start outcome unknown"))
			return item, nil
		}
		event.Fail(ErrBuildRejected)
		status = "failed"
	}
	commit, done := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer done()
	item, err = b.Store.UpdateCrewBuildStart(commit, state.CrewBuildRef{Account: account, Thread: item.ThreadID, Seq: item.Seq}, launch.Epoch, status)
	if err != nil {
		event.Fail(errors.New("build start state unavailable"))
	}
	return item, err
}

func (b *Builds) Reconcile(ctx context.Context, repair bool) error {
	refs, err := b.Store.CrewBuildsToReconcile(ctx, repair)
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
