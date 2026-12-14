package projectartifacts

import (
	"context"
	"errors"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"net/http"
	"os"
	"path/filepath"
	"time"
)

func (g *Service) ReapAppWorkers(ctx context.Context) {
	g.host.AppLifecycle.Lock()
	defer g.host.AppLifecycle.Unlock()
	rows, err := g.store.ActiveLocalApps(ctx)
	if err != nil {
		obs.From(ctx).Fail(err)
		return
	}
	for _, a := range rows {
		if ctx.Err() != nil {
			return
		}
		if _, err := g.appWorker(ctx, a.RunID); err == nil || os.IsNotExist(err) && time.Since(time.UnixMilli(a.StartedAt)) < time.Minute {
			continue
		}
		if err := g.recoverAppRun(ctx, a.RunID); err != nil {
			obs.From(ctx).Fail(err)
		}
	}
}

// appWorker returns the run's worker only if it answers: a live worker always serves /state from its own
// listener, so a stale worker.json (a crash, a reboot that reused its PID) reads as dead.
func (g *Service) appWorker(ctx context.Context, run string) (network.WorkerRecord, error) {
	record, err := network.ReadAppWorker(g.home, run)
	if err != nil {
		return record, err
	}
	response, err := network.LocalRequest(ctx, record, http.MethodGet, "/state", "", 2*time.Second)
	if err != nil {
		return record, err
	}
	response.Body.Close()
	if response.StatusCode != http.StatusNoContent {
		return record, errors.New("app worker does not answer")
	}
	return record, nil
}

// recoverAppRun ends a run whose worker is gone: it stops the verified process group and records the loss.
func (g *Service) recoverAppRun(ctx context.Context, run string) error {
	ctx, event := obs.Start(ctx, "app", "worker_lost")
	defer event.End()
	event.Set("run_id", run)
	event.Fail(errors.New("app worker exited without recording its final state"))
	if !network.ValidSessionID(run) {
		return errors.New("invalid app run ID")
	}
	root := filepath.Join(g.home, "network", "apps", run)
	if err := network.RecoverAppProcess(filepath.Join(root, "child.json")); err != nil {
		return err
	}
	if err := g.store.SetAppPhase(ctx, run, "failed", "worker_lost", nil); err != nil {
		return err
	}
	if err := os.Remove(filepath.Join(root, "worker.json")); err != nil && !os.IsNotExist(err) {
		return err
	}
	return nil
}
