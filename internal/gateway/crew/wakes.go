package crew

import (
	"cmp"
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

const (
	wakePoll      = 5 * time.Minute
	wakeLifetime  = 30 * 24 * time.Hour
	wakeHeartbeat = 15 * time.Second
)

// WakeScheduler owns scheduling on Main. Its HTTP handler expects the gateway's verified account and Main routing.
type WakeScheduler struct {
	Store       *state.Store
	Clock       func() time.Time
	HTTPClient  *http.Client
	GitHubURL   string
	GitHubToken func(context.Context, string, state.CrewWakeSchedule) (string, error)
	CaughtUp    func() bool
	init        sync.Once
	changed     chan struct{}
}

func (s *WakeScheduler) now() time.Time {
	if s.Clock != nil {
		return s.Clock().Round(0)
	}
	return time.Now().Round(0)
}

func (s *WakeScheduler) notify() {
	select {
	case s.signal() <- struct{}{}:
	default:
	}
}

func (s *WakeScheduler) signal() chan struct{} {
	s.init.Do(func() { s.changed = make(chan struct{}, 1) })
	return s.changed
}

// OnSessionChange prompts an early pass. The persisted state remains the source of wake signals.
func (s *WakeScheduler) OnSessionChange(_ context.Context, _, _ string) { s.notify() }

func (s *WakeScheduler) Run(ctx context.Context) {
	for ctx.Err() == nil {
		delay, err := s.tick(ctx)
		if err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "crew.wake", "schedule")
			event.Fail(err)
			event.End()
		}
		timer := time.NewTimer(delay)
		select {
		case <-ctx.Done():
		case <-s.signal():
		case <-timer.C:
		}
		timer.Stop()
	}
}

func (s *WakeScheduler) tick(ctx context.Context) (time.Duration, error) {
	if s.CaughtUp != nil && !s.CaughtUp() {
		return wakeHeartbeat, nil
	}
	writer, err := s.Store.ActiveCrewAuthority(ctx)
	if errors.Is(err, state.ErrCrewUnavailable) {
		return wakeHeartbeat, nil
	}
	if err != nil {
		return wakeHeartbeat, err
	}
	wakes, err := s.Store.ScheduledCrewWakes(ctx)
	if err != nil {
		return wakeHeartbeat, err
	}
	now := s.now()
	delay := wakeHeartbeat
	for _, wake := range wakes {
		if ctx.Err() != nil {
			break
		}
		if wake.NextDue > now.UnixMilli() {
			delay = min(delay, time.UnixMilli(wake.NextDue).Sub(now))
		}
		if wake.ExpiresAt > now.UnixMilli() {
			delay = min(delay, time.UnixMilli(wake.ExpiresAt).Sub(now))
		}
		if err := s.schedule(ctx, writer.Epoch, wake, now); err != nil && !errors.Is(err, state.ErrCrewConflict) && !errors.Is(err, state.ErrCrewNotFound) && !errors.Is(err, state.ErrCrewBusy) {
			if errors.Is(err, state.ErrCrewUnavailable) {
				break
			}
			_, event := obs.Start(ctx, "crew.wake", "schedule wake")
			event.Set("wake_id", wake.ID)
			event.Set("kind", wake.Kind)
			event.Fail(err)
			event.End()
		}
	}
	return delay, nil
}

func (s *WakeScheduler) schedule(ctx context.Context, epoch int64, wake state.CrewWake, now time.Time) error {
	millis := now.UnixMilli()
	expired := wake.ExpiresAt != 0 && wake.ExpiresAt <= millis
	if !expired && wake.NextDue > millis {
		return nil
	}
	account, err := s.Store.CrewWakeAccount(ctx, wake.ID)
	if err != nil {
		return err
	}
	if expired {
		return s.Store.ObserveCrewWake(ctx, account, wake, epoch, now, 0, "")
	}
	slot := state.CrewWakeSlot{Status: "queued"}
	var build string
	switch wake.Kind {
	case "once", "daily":
		if wake.NextDue == 0 {
			return nil
		}
		slot.DueAt = wake.NextDue
		if wake.Kind == "daily" {
			next, err := nextDaily(wake.Spec, now)
			if err != nil {
				return err
			}
			slot.NextDue = next.UnixMilli()
		}
	case "ci":
		return s.pollCI(ctx, account, epoch, wake, now)
	case "build_finished", "build_needs_you":
		var at int64
		build, at, err = s.Store.CrewWakeBuildSignal(ctx, account, wake, now)
		if err != nil || at == 0 {
			return err
		}
		slot.Key = "event:" + build + ":" + strconv.FormatInt(at, 10)
		slot.SourceSince = at
	default:
		return state.ErrCrewInvalid
	}
	_, err = s.claim(ctx, account, epoch, wake, slot, now, build)
	return err
}

func (s *WakeScheduler) claim(ctx context.Context, account string, epoch int64, wake state.CrewWake, slot state.CrewWakeSlot, now time.Time, build string) (bool, error) {
	key := slot.Key
	if slot.DueAt != 0 {
		key = "due:" + strconv.FormatInt(slot.DueAt, 10)
	}
	body := network.MustRawJSON(struct {
		Text    string `json:"text"`
		ID      string `json:"wake_id"`
		Name    string `json:"name"`
		Kind    string `json:"kind"`
		Slot    string `json:"slot"`
		Status  string `json:"status"`
		CIState string `json:"ci_state,omitempty"`
		Manual  bool   `json:"manual,omitempty"`
		Session string `json:"session_id,omitempty"`
	}{wake.Name, wake.ID, wake.Name, wake.Kind, key, slot.Status, slot.CIState, slot.Manual, build})
	return s.Store.ClaimCrewWakeSlot(ctx, account, wake.ID, wake.Rev, epoch, slot, now, &state.CrewItem{Body: body})
}

// Resolve a wall time by trying each actual offset near its day and round-tripping it.
func nextDaily(spec state.CrewWakeSchedule, after time.Time) (time.Time, error) {
	wall, err := time.Parse("15:04", spec.Time)
	if err != nil || wall.Format("15:04") != spec.Time || spec.TZ == "" || spec.TZ == "Local" {
		return time.Time{}, state.ErrCrewInvalid
	}
	loc, err := time.LoadLocation(spec.TZ)
	if err != nil {
		return time.Time{}, state.ErrCrewInvalid
	}
	y, m, d := after.In(loc).Date()
	base := time.Date(y, m, d, wall.Hour(), wall.Minute(), 0, 0, time.UTC)
	for day := range 3 {
		wallUTC := base.AddDate(0, 0, day)
		var first time.Time
		for probe, end := wallUTC.Add(-24*time.Hour), wallUTC.Add(24*time.Hour); !probe.After(end); {
			local := probe.In(loc)
			_, offset := local.Zone()
			candidate := wallUTC.Add(-time.Duration(offset) * time.Second)
			_, actual := candidate.In(loc).Zone()
			if offset == actual && (first.IsZero() || candidate.Before(first)) {
				first = candidate
			}
			_, boundary := local.ZoneBounds()
			if boundary.IsZero() || !boundary.After(probe) {
				break
			}
			probe = boundary
		}
		if !first.IsZero() && first.After(after) {
			return first.UTC(), nil
		}
	}
	return time.Time{}, state.ErrCrewInvalid
}

var githubRepo = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9_.-]{1,100}$`)

func validCISchedule(spec state.CrewWakeSchedule) bool {
	repo := strings.ToLower(spec.Repo)
	if !githubRepo.MatchString(repo) || strings.HasSuffix(repo, "/.") || strings.HasSuffix(repo, "/..") || spec.ProjectKey != "github.com/"+repo {
		return false
	}
	branch := spec.Branch
	if len(branch) == 0 || len(branch) > 255 || branch == "@" || strings.Contains(branch, "..") || strings.Contains(branch, "@{") || strings.Contains(branch, "//") || strings.HasPrefix(branch, "-") || strings.HasSuffix(branch, ".") {
		return false
	}
	for part := range strings.SplitSeq(branch, "/") {
		if part == "" || strings.HasPrefix(part, ".") || strings.HasSuffix(part, ".lock") || strings.ContainsAny(part, " ~^:?*[\\") {
			return false
		}
		for _, c := range part {
			if c < 32 || c == 127 {
				return false
			}
		}
	}
	return true
}

func configureWake(w *state.CrewWake, old state.CrewWake, now time.Time, renew bool) error {
	if len(w.Spec.ProjectKey) > 512 {
		return state.ErrCrewInvalid
	}
	changed := old.ID == "" || w.Kind != old.Kind || w.Spec != old.Spec || w.Enabled && !old.Enabled
	if len(w.Spec.Time) > 64 || len(w.Spec.TZ) > 128 || len(w.Spec.Repo) > 140 || len(w.Spec.Branch) > 255 {
		return state.ErrCrewInvalid
	}
	if !changed && !renew {
		return nil
	}
	if w.Kind != "once" {
		w.ExpiresAt = now.Add(wakeLifetime).UnixMilli()
	}
	if !changed {
		return nil
	}
	w.NextDue, w.SourceSince = 0, now.UnixMilli()
	switch w.Kind {
	case "once":
		due, err := time.Parse(time.RFC3339, w.Spec.Time)
		if err != nil || due.UnixMilli() <= now.UnixMilli() {
			return state.ErrCrewInvalid
		}
		w.NextDue, w.ExpiresAt = due.UnixMilli(), 0
	case "daily":
		due, err := nextDaily(w.Spec, now)
		if err != nil {
			return err
		}
		w.NextDue = due.UnixMilli()
	case "ci":
		if !validCISchedule(w.Spec) {
			return state.ErrCrewInvalid
		}
		w.NextDue = now.UnixMilli()
	case "build_finished", "build_needs_you":
	default:
		return state.ErrCrewInvalid
	}
	return nil
}

type wakeInput struct {
	AgentID  string                  `json:"agent_id"`
	ThreadID string                  `json:"thread_id"`
	Name     *string                 `json:"name"`
	Kind     *string                 `json:"kind"`
	Spec     *state.CrewWakeSchedule `json:"spec"`
	Enabled  *bool                   `json:"enabled"`
	Rev      int64                   `json:"rev"`
	Renew    bool                    `json:"renew"`
}

type wakeResponse struct {
	ID         string                 `json:"id"`
	AgentID    string                 `json:"agent_id"`
	ThreadID   string                 `json:"thread_id"`
	Name       string                 `json:"name"`
	Kind       string                 `json:"kind"`
	Spec       state.CrewWakeSchedule `json:"spec"`
	Enabled    bool                   `json:"enabled"`
	NextDue    string                 `json:"next_due,omitempty"`
	LastSlot   string                 `json:"last_slot,omitempty"`
	LastStatus string                 `json:"last_status,omitempty"`
	Failures   int                    `json:"failures"`
	SilentRuns int                    `json:"silent_runs"`
	ExpiresAt  string                 `json:"expires_at,omitempty"`
	Rev        int64                  `json:"rev"`
}

func presentWake(w state.CrewWake) wakeResponse {
	response := wakeResponse{ID: w.ID, AgentID: w.AgentID, ThreadID: w.ThreadID, Name: w.Name, Kind: w.Kind, Spec: w.Spec, Enabled: w.Enabled, LastStatus: w.LastStatus, Failures: w.Failures, SilentRuns: w.SilentRuns, Rev: w.Rev}
	if w.LastRunAt != 0 {
		response.LastSlot = time.UnixMilli(w.LastRunAt).UTC().Format(time.RFC3339Nano)
	}
	if w.NextDue != 0 {
		response.NextDue = time.UnixMilli(w.NextDue).UTC().Format(time.RFC3339Nano)
	}
	if w.ExpiresAt != 0 {
		response.ExpiresAt = time.UnixMilli(w.ExpiresAt).UTC().Format(time.RFC3339Nano)
	}
	return response
}

// WakeRoutes is shared by the gateway route table and the wake handler.
func WakeRoutes() []string {
	return []string{"GET /api/crew/wakes", "POST /api/crew/wakes", "PATCH /api/crew/wakes/{id}", "DELETE /api/crew/wakes/{id}", "POST /api/crew/wakes/{id}/run", "GET /api/crew/wakes/{id}/runs"}
}

func (s *WakeScheduler) Handler(account func(*http.Request) string) http.Handler {
	mux := http.NewServeMux()
	for _, pattern := range WakeRoutes() {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			id := account(r)
			if id == "" {
				http.Error(w, "account required", http.StatusUnauthorized)
				return
			}
			if err := s.serve(w, r, id); err != nil {
				writeWakeError(w, r, err)
			}
		})
	}
	return mux
}

func (s *WakeScheduler) serve(w http.ResponseWriter, r *http.Request, account string) error {
	ctx, id := r.Context(), r.PathValue("id")
	if r.Method == http.MethodGet && id == "" {
		wakes, err := s.Store.CrewWakes(ctx, account)
		if err != nil {
			return err
		}
		results := make([]wakeResponse, 0, len(wakes))
		for _, wake := range wakes {
			results = append(results, presentWake(wake))
		}
		network.WriteJSON(w, map[string][]wakeResponse{"wakes": results})
		return nil
	}
	if r.Method == http.MethodGet {
		wake, err := s.Store.CrewWake(ctx, account, id)
		if err != nil {
			return err
		}
		runs, err := s.Store.CrewWakeRuns(ctx, account, wake)
		if err != nil {
			return err
		}
		network.WriteJSON(w, map[string][]state.CrewWakeRun{"runs": runs})
		return nil
	}
	writer, err := s.Store.ActiveCrewAuthority(ctx)
	if err != nil {
		return err
	}
	var wake state.CrewWake
	if id != "" {
		wake, err = s.Store.CrewWake(ctx, account, id)
		if err != nil {
			return err
		}
	}
	now := s.now()
	if r.Method == http.MethodPost && id != "" {
		if s.CaughtUp != nil && !s.CaughtUp() {
			return state.ErrCrewUnavailable
		}
		key := r.Header.Get("Idempotency-Key")
		if len(key) > 128 {
			return state.ErrCrewInvalid
		}
		slot := state.CrewWakeSlot{Key: "manual:" + cmp.Or(key, rand.Text()), Status: "queued", Manual: true}
		_, err := s.claim(ctx, account, writer.Epoch, wake, slot, now, "")
		if err != nil {
			return err
		}
		s.notify()
		w.WriteHeader(http.StatusAccepted)
		return nil
	}
	if r.Method == http.MethodDelete {
		rev, err := strconv.ParseInt(r.URL.Query().Get("rev"), 10, 64)
		if err != nil || rev <= 0 {
			return state.ErrCrewInvalid
		}
		if err := s.Store.DeleteCrewWake(ctx, account, id, rev); err != nil {
			return err
		}
		s.notify()
		w.WriteHeader(http.StatusNoContent)
		return nil
	}
	var input wakeInput
	if !network.ReadJSONLimit(w, r, &input, 4096) {
		obs.From(ctx).Fail(state.ErrCrewInvalid)
		return nil
	}
	old := wake
	if id == "" {
		wake.AgentID, wake.ThreadID, wake.Enabled = input.AgentID, input.ThreadID, true
	}
	if input.AgentID != "" && wake.AgentID != input.AgentID || input.ThreadID != "" && wake.ThreadID != input.ThreadID {
		return state.ErrCrewInvalid
	}
	if wake.Rev != input.Rev {
		return state.ErrCrewConflict
	}
	if input.Name != nil {
		wake.Name = strings.TrimSpace(*input.Name)
	}
	if input.Kind != nil {
		wake.Kind = *input.Kind
	}
	if input.Spec != nil {
		wake.Spec = *input.Spec
	}
	if input.Enabled != nil {
		wake.Enabled = *input.Enabled
	}
	if err := configureWake(&wake, old, now, input.Renew); err != nil {
		return err
	}
	saved, err := s.Store.SaveCrewWake(ctx, account, wake)
	if err != nil {
		return err
	}
	s.notify()
	network.WriteJSON(w, presentWake(saved))
	return nil
}

func writeWakeError(w http.ResponseWriter, r *http.Request, err error) {
	obs.From(r.Context()).Fail(err)
	status, code := http.StatusInternalServerError, "wake_failed"
	switch {
	case errors.Is(err, state.ErrCrewNotFound):
		status, code = http.StatusNotFound, "not_found"
	case errors.Is(err, state.ErrCrewUnavailable):
		status, code = http.StatusServiceUnavailable, "main_unavailable"
	case errors.Is(err, state.ErrCrewConflict):
		status, code = http.StatusConflict, "stale_rev"
	case errors.Is(err, state.ErrCrewBusy):
		status, code = http.StatusConflict, "wake_busy"
	case errors.Is(err, state.ErrCrewInvalid):
		status, code = http.StatusBadRequest, "invalid_wake"
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(map[string]string{"error": code})
}
