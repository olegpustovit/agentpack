package state

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"
)

type CrewWakeSchedule struct {
	Time       string `json:"time"`
	TZ         string `json:"tz"`
	ProjectKey string `json:"project_key"`
	Repo       string `json:"repo"`
	Branch     string `json:"branch"`
}

type CrewWake struct {
	ID         string           `json:"id"`
	AgentID    string           `json:"agent_id"`
	ThreadID   string           `json:"thread_id"`
	Name       string           `json:"name"`
	Kind       string           `json:"kind"`
	Spec       CrewWakeSchedule `json:"spec"`
	Enabled    bool             `json:"enabled"`
	NextDue    int64            `json:"next_due"`
	LastSlot   string           `json:"last_slot"`
	LastStatus string           `json:"last_status"`
	Failures   int              `json:"failures"`
	SilentRuns int              `json:"silent_runs"`
	ExpiresAt  int64            `json:"expires_at"`
	Rev        int64            `json:"rev"`
}

const crewWakes = "SELECT id,agent_id,thread_id,spec FROM crew_wakes WHERE account=?" + crewAccount

func scanCrewWake(row crewScanner) (CrewWake, error) {
	var w CrewWake
	var id, agent, thread string
	err := scanCrewJSON(row, &w, &id, &agent, &thread)
	w.ID, w.AgentID, w.ThreadID = id, agent, thread
	return w, err
}

func (s *Store) CrewWakes(ctx context.Context, account string) ([]CrewWake, error) {
	return crewList(ctx, s.Reader, scanCrewWake, crewWakes+" ORDER BY id", account)
}

func (s *Store) DueCrewWakes(ctx context.Context, account string, now time.Time, limit int) ([]CrewWake, error) {
	return crewList(ctx, s.Reader, scanCrewWake, crewWakes+` AND json_extract(spec,'$.enabled')=1
 AND json_extract(spec,'$.next_due') BETWEEN 1 AND ?
 AND (json_extract(spec,'$.expires_at')=0 OR json_extract(spec,'$.expires_at')>?)
 ORDER BY json_extract(spec,'$.next_due'),id LIMIT ?`, account, now.UnixMilli(), now.UnixMilli(), min(max(limit, 1), 200))
}

func (s *Store) SaveCrewWake(ctx context.Context, account string, w CrewWake) (CrewWake, error) {
	if strings.TrimSpace(w.Name) == "" || !slices.Contains([]string{"build_finished", "build_needs_you", "once", "daily", "ci"}, w.Kind) || w.NextDue < 0 || w.ExpiresAt < 0 {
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
			w.LastSlot, w.LastStatus, w.Failures, w.SilentRuns = "", "", 0, 0
			return crewJSON(ctx, tx, w, "INSERT INTO crew_wakes(spec,id,account,agent_id,thread_id) VALUES(?,?,?,?,?)", w.ID, account, w.AgentID, w.ThreadID)
		}
		old, err := scanCrewWake(tx.QueryRowContext(ctx, crewWakes+" AND id=?", account, w.ID))
		if err != nil {
			return err
		}
		if old.Rev != w.Rev || old.AgentID != w.AgentID || old.ThreadID != w.ThreadID {
			return ErrCrewConflict
		}
		w.LastSlot, w.LastStatus, w.Failures, w.SilentRuns = old.LastSlot, old.LastStatus, old.Failures, old.SilentRuns
		w.Rev++
		return crewJSON(ctx, tx, w, "UPDATE crew_wakes SET spec=? WHERE account=? AND id=?", account, w.ID)
	})
	return w, err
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
		_, err = tx.ExecContext(ctx, "DELETE FROM crew_wakes WHERE account=? AND id=?", account, id)
		return err
	})
}

type CrewWakeSlot struct {
	Key     string
	DueAt   int64
	NextDue int64
	Status  string
}

// ClaimCrewWakeSlot commits schedule advancement, deduplication and optional
// turn admission together. DueAt is zero for a durable event or manual run.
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
		if w.Rev != rev || !w.Enabled || w.ExpiresAt != 0 && w.ExpiresAt <= now.UnixMilli() || slot.DueAt > 0 && (w.NextDue != slot.DueAt || slot.DueAt > now.UnixMilli()) {
			return ErrCrewConflict
		}
		if _, err := crewActiveMember(ctx, tx, account, w.ThreadID, w.AgentID); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, "INSERT INTO crew_wake_runs(account,wake_id,slot) VALUES(?,?,?)", account, id, slot.Key); err != nil {
			return err
		}
		if item != nil {
			post := *item
			post.ThreadID, post.Kind, post.AuthorKind, post.OpID = w.ThreadID, "wake", "system", fmt.Sprintf("wake:%s:%x", id, sha256.Sum256([]byte(slot.Key)))
			saved, _, err := appendCrewItem(ctx, tx, account, post)
			if err != nil {
				return err
			}
			if _, err := enqueueCrewTurn(ctx, tx, account, CrewTurn{ThreadID: w.ThreadID, AgentID: w.AgentID, TriggerSeq: saved.Seq}); err != nil {
				return err
			}
		}
		if slot.DueAt != 0 {
			w.NextDue = slot.NextDue
			if w.Kind == "once" {
				w.Enabled, w.NextDue = false, 0
			}
		}
		w.LastSlot, w.LastStatus = slot.Key, slot.Status
		w.Rev++
		claimed = true
		return crewJSON(ctx, tx, w, "UPDATE crew_wakes SET spec=? WHERE account=? AND id=?", account, id)
	})
	return claimed && err == nil, err
}
