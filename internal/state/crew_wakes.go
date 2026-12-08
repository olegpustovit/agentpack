package state

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"
)

const CrewWakeInterval = 15 * time.Minute

type CrewWakeSchedule struct {
	Time       string `json:"time"`
	TZ         string `json:"tz"`
	ProjectKey string `json:"project_key"`
	Repo       string `json:"repo"`
	Branch     string `json:"branch"`
}

type CrewWake struct {
	ID          string           `json:"id"`
	AgentID     string           `json:"agent_id"`
	ThreadID    string           `json:"thread_id"`
	Name        string           `json:"name"`
	Kind        string           `json:"kind"`
	Spec        CrewWakeSchedule `json:"spec"`
	Enabled     bool             `json:"enabled"`
	NextDue     int64            `json:"next_due"`
	LastSlot    string           `json:"last_slot"`
	LastStatus  string           `json:"last_status"`
	Failures    int              `json:"failures"`
	SilentRuns  int              `json:"silent_runs"`
	ExpiresAt   int64            `json:"expires_at"`
	Rev         int64            `json:"rev"`
	LastRunAt   int64            `json:"last_run_at,omitempty"`
	ActiveTurn  string           `json:"active_turn,omitempty"`
	SourceSince int64            `json:"source_since,omitempty"`
	CIState     string           `json:"ci_state,omitempty"`
}

const crewWakes = "SELECT id,agent_id,thread_id,spec FROM crew_wakes WHERE account=?" + crewAccount

func scanCrewWake(row crewScanner) (CrewWake, error) {
	var w CrewWake
	var id, agent, thread string
	err := scanCrewJSON(row, &w, &id, &agent, &thread)
	w.ID, w.AgentID, w.ThreadID = id, agent, thread
	return w, err
}

func (s *Store) CrewWake(ctx context.Context, account, id string) (CrewWake, error) {
	return scanCrewWake(s.Reader.QueryRowContext(ctx, crewWakes+" AND id=?", account, id))
}

func (s *Store) CrewWakes(ctx context.Context, account string) ([]CrewWake, error) {
	return crewList(ctx, s.Reader, scanCrewWake, crewWakes+" ORDER BY id", account)
}

const crewWakeDue = ` AND json_extract(spec,'$.enabled')=1
 AND json_extract(spec,'$.next_due') BETWEEN 1 AND ?
 AND (json_extract(spec,'$.expires_at')=0 OR json_extract(spec,'$.expires_at')>?)`

func (s *Store) DueCrewWakes(ctx context.Context, account string, now time.Time, limit int) ([]CrewWake, error) {
	return crewList(ctx, s.Reader, scanCrewWake, crewWakes+crewWakeDue+" ORDER BY json_extract(spec,'$.next_due'),id LIMIT ?", account, now.UnixMilli(), now.UnixMilli(), min(max(limit, 1), 200))
}

// ScheduledCrewWakes includes event watches and expired watches that need to be paused.
func (s *Store) ScheduledCrewWakes(ctx context.Context) ([]CrewWake, error) {
	return crewList(ctx, s.Reader, scanCrewWake, `SELECT w.id,w.agent_id,w.thread_id,w.spec FROM crew_wakes w
 JOIN crew_threads t ON t.id=w.thread_id AND t.account=w.account
 JOIN crew_agents a ON a.id=w.agent_id AND a.account=w.account
 JOIN crew_members m ON m.thread_id=w.thread_id AND m.agent_id=w.agent_id AND m.account=w.account
 WHERE json_extract(w.spec,'$.enabled')=1 AND json_extract(t.spec,'$.archived_at')=0
 AND json_extract(a.spec,'$.retired_at')=0 AND json_extract(m.spec,'$.active')=1
 AND w.account IN (SELECT incarnation FROM users WHERE disabled=0 AND incarnation<>'')
 ORDER BY w.id`)
}

func (s *Store) CrewWakeAccount(ctx context.Context, id string) (string, error) {
	var account string
	err := s.Reader.QueryRowContext(ctx, "SELECT account FROM crew_wakes WHERE id=?"+crewAccount, id).Scan(&account)
	return account, crewScan(err)
}

func (s *Store) SaveCrewWake(ctx context.Context, account string, w CrewWake) (CrewWake, error) {
	if strings.TrimSpace(w.Name) == "" || len(w.Name) > 160 || !slices.Contains([]string{"build_finished", "build_needs_you", "once", "daily", "ci"}, w.Kind) || w.NextDue < 0 || w.ExpiresAt < 0 {
		return CrewWake{}, ErrCrewInvalid
	}
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		if _, err := crewActiveMember(ctx, tx, account, w.ThreadID, w.AgentID); err != nil {
			return err
		}
		if w.ID == "" {
			if w.Rev != 0 {
				return ErrCrewInvalid
			}
			w.ID, w.Rev = rand.Text(), 1
			w.LastSlot, w.LastStatus, w.ActiveTurn, w.CIState = "", "", "", ""
			w.LastRunAt, w.Failures, w.SilentRuns = 0, 0, 0
			return crewJSON(ctx, tx, w, "INSERT INTO crew_wakes(spec,id,account,agent_id,thread_id) VALUES(?,?,?,?,?)", w.ID, account, w.AgentID, w.ThreadID)
		}
		old, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, w.ID))
		if err != nil {
			return err
		}
		if old.Rev != w.Rev || old.AgentID != w.AgentID || old.ThreadID != w.ThreadID {
			return ErrCrewConflict
		}
		w.LastSlot, w.LastStatus, w.LastRunAt = old.LastSlot, old.LastStatus, old.LastRunAt
		w.Failures, w.SilentRuns, w.ActiveTurn, w.CIState = old.Failures, old.SilentRuns, old.ActiveTurn, old.CIState
		if old.Kind != w.Kind || old.Spec != w.Spec || old.Enabled != w.Enabled {
			if err := cancelQueuedWake(ctx, tx, account, old); err != nil {
				return err
			}
			w.ActiveTurn, w.CIState = "", ""
			if !w.Enabled && old.ActiveTurn != "" {
				w.LastStatus = "canceled"
			}
			if w.Enabled {
				w.Failures, w.SilentRuns, w.LastStatus = 0, 0, ""
			}
		}
		return updateCrewWake(ctx, tx, account, &w)
	})
	return w, err
}

func updateCrewWake(ctx context.Context, tx *sql.Tx, account string, w *CrewWake) error {
	w.Rev++
	return crewJSON(ctx, tx, *w, "UPDATE crew_wakes SET spec=? WHERE account=? AND id=?", account, w.ID)
}

func cancelQueuedWake(ctx context.Context, tx *sql.Tx, account string, w CrewWake) error {
	if w.ActiveTurn == "" {
		return nil
	}
	_, err := tx.ExecContext(ctx, `UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,'$.rev',json_extract(execution,'$.rev')+1)
 WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued'`, time.Now().UnixMilli(), account, w.ActiveTurn)
	return err
}

func (s *Store) DeleteCrewWake(ctx context.Context, account, id string, rev int64) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		w, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if w.Rev != rev {
			return ErrCrewConflict
		}
		if err := cancelQueuedWake(ctx, tx, account, w); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, "DELETE FROM crew_wakes WHERE account=? AND id=?", account, id)
		return err
	})
}

type CrewWakeSlot struct {
	Key         string
	DueAt       int64
	NextDue     int64
	Status      string
	Manual      bool
	CIState     string
	SourceSince int64
}

// ClaimCrewWakeSlot commits schedule advancement, deduplication and turn admission together.
func (s *Store) ClaimCrewWakeSlot(ctx context.Context, account, id string, rev, epoch int64, slot CrewWakeSlot, now time.Time, item *CrewItem) (bool, error) {
	if slot.DueAt > 0 {
		slot.Key = "due:" + strconv.FormatInt(slot.DueAt, 10)
	}
	if slot.Key == "" || len(slot.Key) > 256 || slot.DueAt < 0 || slot.NextDue < 0 || slot.DueAt > 0 && slot.NextDue > 0 && slot.NextDue <= slot.DueAt {
		return false, ErrCrewInvalid
	}
	claimed := false
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, a CrewAuthority) error {
		if epoch != a.Epoch {
			return ErrCrewUnavailable
		}
		w, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, id))
		if err != nil {
			return err
		}
		var exists bool
		if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM crew_wake_runs WHERE account=? AND wake_id=? AND slot=?)", account, id, slot.Key).Scan(&exists); err != nil || exists {
			return err
		}
		if w.Rev != rev || !w.Enabled && !slot.Manual || w.ExpiresAt != 0 && w.ExpiresAt <= now.UnixMilli() || slot.DueAt > 0 && (w.NextDue != slot.DueAt || slot.DueAt > now.UnixMilli()) {
			return ErrCrewConflict
		}
		if w.LastSlot != "" && now.UnixMilli()-w.LastRunAt < CrewWakeInterval.Milliseconds() {
			return ErrCrewBusy
		}
		if w.ActiveTurn != "" {
			turn, err := scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", account, w.ActiveTurn))
			if err != nil {
				return err
			}
			if turn.Status == "queued" || turn.Status == "running" {
				return ErrCrewBusy
			}
		}
		if _, err := crewActiveMember(ctx, tx, account, w.ThreadID, w.AgentID); err != nil {
			return err
		}
		if item == nil {
			return ErrCrewInvalid
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO crew_wake_runs(account,wake_id,slot) VALUES(?,?,?)", account, id, slot.Key); err != nil {
			return err
		}
		post := *item
		post.ThreadID, post.Kind, post.AuthorKind, post.OpID = w.ThreadID, "wake", "system", fmt.Sprintf("wake:%s:%x", id, sha256.Sum256([]byte(slot.Key)))
		saved, _, err := appendCrewItem(ctx, tx, account, post)
		if err != nil {
			return err
		}
		if slot.Status != "failed" {
			turn, err := enqueueCrewTurn(ctx, tx, account, CrewTurn{ID: post.OpID, ThreadID: w.ThreadID, AgentID: w.AgentID, TriggerSeq: saved.Seq})
			if err != nil {
				return err
			}
			w.ActiveTurn = turn.ID
		}
		if slot.DueAt != 0 {
			w.NextDue = slot.NextDue
		}
		if slot.SourceSince != 0 {
			w.SourceSince = slot.SourceSince
		}
		if slot.CIState != "" {
			w.CIState = slot.CIState
		}
		w.LastSlot, w.LastStatus = slot.Key, slot.Status
		w.LastRunAt = now.UnixMilli()
		if slot.Status == "failed" {
			w.ActiveTurn = ""
			countWakeOutcome(&w, "failed", false)
		}
		claimed = true
		return updateCrewWake(ctx, tx, account, &w)
	})
	return claimed && err == nil, err
}

// ObserveCrewWake changes a poll cursor or expires the watch without creating a run.
func (s *Store) ObserveCrewWake(ctx context.Context, account string, wake CrewWake, epoch int64, now time.Time, nextDue int64, ciState string) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx, a CrewAuthority) error {
		if epoch != a.Epoch {
			return ErrCrewUnavailable
		}
		w, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, wake.ID))
		if err != nil {
			return err
		}
		if w.Rev != wake.Rev || !w.Enabled {
			return ErrCrewConflict
		}
		if w.ExpiresAt != 0 && w.ExpiresAt <= now.UnixMilli() {
			if err := cancelQueuedWake(ctx, tx, account, w); err != nil {
				return err
			}
			w.Enabled, w.LastStatus, w.ActiveTurn = false, "expired", ""
		} else {
			w.NextDue, w.CIState = nextDue, ciState
		}
		return updateCrewWake(ctx, tx, account, &w)
	})
}

func countWakeOutcome(w *CrewWake, status string, visible bool) {
	w.LastStatus = status
	switch status {
	case "failed", "interrupted":
		w.Failures++
		w.SilentRuns = 0
	case "completed", "needs_you":
		w.Failures = 0
		if visible {
			w.SilentRuns = 0
		} else {
			w.SilentRuns++
		}
	}
	if w.Failures >= 3 || w.SilentRuns >= 10 || w.Kind == "once" && w.NextDue == 0 {
		w.Enabled = false
	}
}

func crewWakeForTurn(ctx context.Context, tx *sql.Tx, account string, t CrewTurn) (*CrewWake, error) {
	wake, rest, ok := strings.Cut(t.ID, ":")
	if !ok || wake != "wake" {
		return nil, nil
	}
	id, _, _ := strings.Cut(rest, ":")
	w, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, id))
	if errors.Is(err, ErrCrewNotFound) {
		return &CrewWake{}, nil
	}
	return &w, err
}

func finishCrewWakeTurn(ctx context.Context, tx *sql.Tx, account string, t CrewTurn, visible bool) error {
	w, err := crewWakeForTurn(ctx, tx, account, t)
	if err != nil || w == nil || w.ActiveTurn != t.ID {
		return err
	}
	w.ActiveTurn = ""
	countWakeOutcome(w, t.Status, visible || t.Status == "needs_you")
	return updateCrewWake(ctx, tx, account, w)
}

// CrewWakeRun keeps historical status in the durable wake item and its turn.
type CrewWakeRun struct {
	Slot   string `json:"slot"`
	At     int64  `json:"at"`
	Status string `json:"status"`
	TurnID string `json:"turn_id,omitempty"`
}

func (s *Store) CrewWakeRuns(ctx context.Context, account string, w CrewWake) ([]CrewWakeRun, error) {
	return crewList(ctx, s.Reader, func(row crewScanner) (CrewWakeRun, error) {
		var run CrewWakeRun
		err := row.Scan(&run.Slot, &run.At, &run.Status, &run.TurnID)
		return run, err
	}, `SELECT json_extract(i.body,'$.slot'), i.at, coalesce(json_extract(t.execution,'$.status'), json_extract(i.body,'$.status')), coalesce(t.id,'')
 FROM crew_items i LEFT JOIN crew_turns t ON t.id=i.op_id AND t.account=i.account
 WHERE i.account=? AND i.thread_id=? AND i.kind='wake' AND json_extract(i.body,'$.wake_id')=?
 ORDER BY i.seq DESC LIMIT 200`, account, w.ThreadID, w.ID)
}

// CrewWakeBuildSignal reads the most recent matching session transition or persisted ACP signal.
func (s *Store) CrewWakeBuildSignal(ctx context.Context, account string, w CrewWake, now time.Time) (sessionID string, at int64, err error) {
	state, event := "idle", "turn_end"
	if w.Kind == "build_needs_you" {
		state, event = "needs_you", "permission_request"
	}
	query := `WITH linked AS (
  SELECT DISTINCT s.id,s.ended_at,s.conversation_state,s.last_event_at,i.at AS linked_at
  FROM crew_items i JOIN sessions s ON s.id=json_extract(i.body,'$.session_id')
  WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='build'
  AND s.owner_email IN (SELECT email FROM users WHERE incarnation=?1 AND disabled=0)
  AND CASE WHEN json_valid(s.started_by) THEN json_extract(s.started_by,'$.incarnation') END=?1
  AND (?3='' OR s.project_key=?3)
 ), signals AS (
  SELECT id,linked_at,max(
   CASE WHEN ?4='idle' THEN ended_at/1000000 ELSE 0 END,
   CASE WHEN conversation_state=?4 AND (?4<>'idle' OR last_event_at>0) THEN coalesce((SELECT hlc/65536 FROM field_clock WHERE "table"='sessions'
     AND pk=CAST(json_array(linked.id) AS BLOB) AND "column"='conversation_state'),0) ELSE 0 END,
   coalesce((SELECT CAST(json_extract(body,'$.ts') AS INTEGER) FROM conversation_events
     WHERE session_id=linked.id AND kind=?5 ORDER BY seq DESC LIMIT 1),0),
   CASE WHEN ?4='needs_you' THEN coalesce((SELECT CAST(json_extract(body,'$.ts') AS INTEGER) FROM conversation_events
     WHERE session_id=linked.id AND kind='elicitation' ORDER BY seq DESC LIMIT 1),0) ELSE 0 END
  ) AS at FROM linked
 ) SELECT id,at FROM signals WHERE at>?6 AND at>=linked_at AND at<=?7 ORDER BY at DESC,id LIMIT 1`
	err = s.Reader.QueryRowContext(ctx, query, account, w.ThreadID, w.Spec.ProjectKey, state, event, w.SourceSince, now.UnixMilli()).Scan(&sessionID, &at)
	if errors.Is(err, sql.ErrNoRows) {
		err = nil
	}
	return
}
