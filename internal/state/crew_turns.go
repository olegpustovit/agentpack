package state

import (
	"bytes"
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"time"
)

type CrewItem struct {
	ThreadID   string          `json:"thread_id"`
	Seq        int64           `json:"seq"`
	ID         string          `json:"id"`
	At         int64           `json:"at"`
	AuthorKind string          `json:"author_kind"`
	AuthorID   string          `json:"author_id"`
	Kind       string          `json:"kind"`
	Body       json.RawMessage `json:"body"`
	To         []string        `json:"to"`
	ReplyTo    int64           `json:"reply_to"`
	OpID       string          `json:"op_id"`
}

const crewItems = "SELECT thread_id,seq,id,at,author_kind,author_id,kind,body,reply_to,op_id,targets FROM crew_items WHERE account=? AND thread_id=?" + crewAccount

func scanCrewItem(row crewScanner) (CrewItem, error) {
	var i CrewItem
	var body string
	err := scanCrewJSON(row, &i.To, &i.ThreadID, &i.Seq, &i.ID, &i.At, &i.AuthorKind, &i.AuthorID, &i.Kind, &body, &i.ReplyTo, &i.OpID)
	i.Body = json.RawMessage(body)
	return i, err
}

// CrewOwner reports whether the account is the enabled owner, the only account Crew serves.
func (s *Store) CrewOwner(ctx context.Context, account string) (bool, error) {
	var owner bool
	err := s.Reader.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM users WHERE incarnation=? AND role='owner' AND disabled=0)", account).Scan(&owner)
	return owner, err
}

// CrewItems returns up to limit items after the sequence cursor; a negative cursor means the latest page.
func (s *Store) CrewItems(ctx context.Context, account, thread string, after int64, limit int) ([]CrewItem, int64, error) {
	limit = min(max(limit, 1), 200)
	var items []CrewItem
	var high int64
	err := Transaction(ctx, s.Reader, func(tx *sql.Tx) error {
		if _, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, thread)); err != nil {
			return err
		}
		if err := tx.QueryRowContext(ctx, "SELECT coalesce(max(seq),0) FROM crew_items WHERE account=? AND thread_id=?", account, thread).Scan(&high); err != nil {
			return err
		}
		if after < 0 {
			after = high - int64(limit)
		}
		var err error
		items, err = crewList(ctx, tx, scanCrewItem, crewItems+" AND seq>? ORDER BY seq LIMIT ?", account, thread, after, limit)
		return err
	})
	return items, high, err
}

func appendCrewItem(ctx context.Context, tx *sql.Tx, account string, i CrewItem) (CrewItem, bool, error) {
	if i.OpID == "" || len(i.OpID) > 256 || len(i.Body) > 64<<10 || !slices.Contains([]string{"owner", "agent", "system"}, i.AuthorKind) ||
		!slices.Contains([]string{"message", "question", "answer", "handoff", "build", "build_request", "wake", "memory", "memory_used", "summary", "notice"}, i.Kind) {
		return CrewItem{}, false, ErrCrewInvalid
	}
	var body bytes.Buffer
	if err := json.Compact(&body, i.Body); err != nil {
		return CrewItem{}, false, crewInvalid("item body")
	}
	i.Body = body.Bytes()
	prev, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", account, i.ThreadID, i.OpID))
	if err == nil {
		if prev.Kind != i.Kind || prev.AuthorKind != i.AuthorKind || prev.AuthorID != i.AuthorID || prev.ReplyTo != i.ReplyTo || !slices.Equal(prev.To, i.To) || !bytes.Equal(prev.Body, i.Body) {
			return CrewItem{}, false, ErrCrewConflict
		}
		return prev, true, nil
	}
	if !errors.Is(err, ErrCrewNotFound) {
		return CrewItem{}, false, err
	}
	thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, i.ThreadID))
	if err != nil {
		return CrewItem{}, false, err
	}
	if thread.ArchivedAt != 0 {
		return CrewItem{}, false, ErrCrewConflict
	}
	if i.ReplyTo != 0 {
		if _, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, i.ThreadID, i.ReplyTo)); err != nil {
			return CrewItem{}, false, err
		}
	}
	for _, id := range i.To {
		if _, err := crewActiveMember(ctx, tx, account, i.ThreadID, id); err != nil {
			return CrewItem{}, false, err
		}
	}
	if i.AuthorKind == "agent" {
		if _, err := crewActiveMember(ctx, tx, account, i.ThreadID, i.AuthorID); err != nil {
			return CrewItem{}, false, err
		}
	}
	if err := tx.QueryRowContext(ctx, "SELECT coalesce(max(seq),0)+1 FROM crew_items WHERE thread_id=? AND account=?", i.ThreadID, account).Scan(&i.Seq); err != nil {
		return CrewItem{}, false, err
	}
	i.ID, i.At = rand.Text(), time.Now().UnixMilli()
	if i.To == nil {
		i.To = []string{}
	}
	err = crewJSON(ctx, tx, i.To, "INSERT INTO crew_items(targets,thread_id,seq,id,account,at,author_kind,author_id,kind,body,reply_to,op_id) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", i.ThreadID, i.Seq, i.ID, account, i.At, i.AuthorKind, i.AuthorID, i.Kind, string(i.Body), i.ReplyTo, i.OpID)
	return i, false, err
}

func (s *Store) AppendItem(ctx context.Context, account string, item CrewItem) (CrewItem, error) {
	var result CrewItem
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		var err error
		result, _, err = appendCrewItem(ctx, tx, account, item)
		return err
	})
	return result, err
}

// AppendItemAndEnqueue commits the triggering item and its routed turn in one batch.
func (s *Store) AppendItemAndEnqueue(ctx context.Context, account string, item CrewItem, turn CrewTurn) (CrewItem, CrewTurn, error) {
	return s.appendItemAndRoute(ctx, account, item, turn, nil)
}

func (s *Store) appendItemAndRoute(ctx context.Context, account string, item CrewItem, turn CrewTurn, resolve func(*sql.Tx) (string, error)) (CrewItem, CrewTurn, error) {
	var result CrewItem
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		var duplicate bool
		var err error
		result, duplicate, err = appendCrewItem(ctx, tx, account, item)
		if err != nil {
			return err
		}
		if duplicate {
			turn, err = scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", account, "route:"+result.ID))
			return err
		}
		if resolve != nil {
			turn.AgentID, err = resolve(tx)
			if err != nil {
				return err
			}
		}
		turn.ID, turn.ThreadID, turn.TriggerSeq = "route:"+result.ID, result.ThreadID, result.Seq
		turn, err = enqueueCrewTurn(ctx, tx, account, turn)
		return err
	})
	return result, turn, err
}

type CrewTurn struct {
	ID         string `json:"id"`
	ThreadID   string `json:"thread_id"`
	AgentID    string `json:"agent_id"`
	TriggerSeq int64  `json:"trigger_seq"`
	ChainRoot  string `json:"chain_root"`
	ChainDepth int    `json:"chain_depth"`
	CrewTurnExecution
}

type CrewTurnExecution struct {
	Visible           bool            `json:"visible,omitempty"`
	Status            string          `json:"status"`
	Attempt           int             `json:"attempt"`
	Epoch             int64           `json:"epoch"`
	NodeID            string          `json:"node_id"`
	SessionID         string          `json:"session_id"`
	StartedAt         int64           `json:"started_at"`
	EndedAt           int64           `json:"ended_at"`
	Receipt           json.RawMessage `json:"receipt"`
	Usage             CrewTurnUsage   `json:"usage"`
	RecalledMemoryIDs []string        `json:"recalled_memory_ids,omitempty"`
	Rev               int64           `json:"rev"`
}

type CrewTurnUsage struct {
	Used   *int64   `json:"used"`
	Size   *int64   `json:"size"`
	Input  *int64   `json:"input"`
	Output *int64   `json:"output"`
	Cost   *float64 `json:"cost"`
}

const crewTurns = "SELECT id,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution FROM crew_turns WHERE account=?" + crewAccount

func scanCrewTurn(row crewScanner) (CrewTurn, error) {
	var t CrewTurn
	err := scanCrewJSON(row, &t.CrewTurnExecution, &t.ID, &t.ThreadID, &t.AgentID, &t.TriggerSeq, &t.ChainRoot, &t.ChainDepth)
	return t, err
}

func (s *Store) CrewTurn(ctx context.Context, account, id string) (CrewTurn, error) {
	return scanCrewTurn(s.Reader.QueryRowContext(ctx, crewTurns+" AND id=?", account, id))
}

func (s *Store) CrewTurns(ctx context.Context, account, thread, status string) ([]CrewTurn, error) {
	return crewList(ctx, s.Reader, scanCrewTurn, crewTurns+" AND (?='' OR thread_id=?) AND (?='' OR json_extract(execution,'$.status')=?) ORDER BY trigger_seq,id", account, thread, thread, status, status)
}

func enqueueCrewTurn(ctx context.Context, tx *sql.Tx, account string, t CrewTurn) (CrewTurn, error) {
	thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, t.ThreadID))
	if err != nil {
		return CrewTurn{}, err
	}
	if thread.ArchivedAt != 0 {
		return CrewTurn{}, ErrCrewConflict
	}
	if _, err := crewActiveMember(ctx, tx, account, t.ThreadID, t.AgentID); err != nil {
		return CrewTurn{}, err
	}
	if _, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, t.ThreadID, t.TriggerSeq)); err != nil {
		return CrewTurn{}, err
	}
	if t.ID == "" {
		t.ID = rand.Text()
	}
	if t.ChainRoot == "" && t.ChainDepth == 0 {
		t.ChainRoot = t.ID
		t.ChainDepth = 1
	} else {
		chain, err := crewList(ctx, tx, scanCrewTurn, crewTurns+" AND thread_id=? AND chain_root=? ORDER BY chain_depth", account, t.ThreadID, t.ChainRoot)
		if err != nil {
			return CrewTurn{}, err
		}
		if len(chain) == 0 || len(chain) >= 4 || t.ChainDepth != len(chain)+1 {
			return CrewTurn{}, ErrCrewConflict
		}
		for _, prev := range chain {
			if prev.AgentID == t.AgentID {
				return CrewTurn{}, ErrCrewConflict
			}
		}
	}
	t.CrewTurnExecution = CrewTurnExecution{Status: "queued", Rev: 1}
	err = crewJSON(ctx, tx, t.CrewTurnExecution, "INSERT INTO crew_turns(execution,id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth) VALUES(?,?,?,?,?,?,?,?)", t.ID, account, t.ThreadID, t.AgentID, t.TriggerSeq, t.ChainRoot, t.ChainDepth)
	return t, err
}

func (s *Store) EnqueueCrewTurn(ctx context.Context, account string, t CrewTurn) (CrewTurn, error) {
	t.ID = ""
	var result CrewTurn
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		var err error
		result, err = enqueueCrewTurn(ctx, tx, account, t)
		return err
	})
	return result, err
}

func (s *Store) ClaimCrewTurn(ctx context.Context, account, id string, epoch int64, now time.Time) (CrewTurn, error) {
	var t CrewTurn
	overBudget := false
	wakeCanceled := false
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, a CrewAuthority) error {
		if epoch != a.Epoch {
			return ErrCrewUnavailable
		}
		var err error
		t, err = scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if t.Status != "queued" {
			return ErrCrewConflict
		}
		wake, err := crewWakeForTurn(ctx, tx, account, t)
		if err != nil {
			return err
		}
		if wake != nil && (wake.ActiveTurn != id || wake.ExpiresAt != 0 && wake.ExpiresAt <= now.UnixMilli()) {
			t.Status, t.EndedAt, t.Rev = "canceled", now.UnixMilli(), t.Rev+1
			wakeCanceled = true
			if err := finishCrewWakeTurn(ctx, tx, account, t, false); err != nil {
				return err
			}
			return crewJSON(ctx, tx, t.CrewTurnExecution, "UPDATE crew_turns SET execution=? WHERE account=? AND id=?", account, id)
		}
		var live bool
		if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM crew_turns WHERE account=? AND thread_id=? AND json_extract(execution,'$.status') IN ('running'))", account, t.ThreadID).Scan(&live); err != nil {
			return err
		}
		if live {
			return ErrCrewBusy
		}
		thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, t.ThreadID))
		if err != nil {
			return err
		}
		if thread.ArchivedAt != 0 {
			return ErrCrewConflict
		}
		agent, err := crewActiveMember(ctx, tx, account, t.ThreadID, t.AgentID)
		if err != nil {
			return err
		}
		day := now.UTC().Truncate(24 * time.Hour)
		var used int
		if err := tx.QueryRowContext(ctx, "SELECT count(*) FROM crew_turns WHERE account=? AND agent_id=? AND json_extract(execution,'$.started_at')>=? AND json_extract(execution,'$.started_at')<?", account, t.AgentID, day.UnixMilli(), day.Add(24*time.Hour).UnixMilli()).Scan(&used); err != nil {
			return err
		}
		t.Rev++
		if used >= agent.BudgetReplies {
			t.Status, t.EndedAt = "canceled", now.UnixMilli()
			overBudget = true
			if err := finishCrewWakeTurn(ctx, tx, account, t, false); err != nil {
				return err
			}
			_, _, err := appendCrewItem(ctx, tx, account, CrewItem{ThreadID: t.ThreadID, AuthorKind: "system", Kind: "notice", Body: json.RawMessage(`{"text":"Daily reply budget reached"}`), OpID: "budget:" + id})
			if err != nil {
				return err
			}
		} else {
			t.Status, t.NodeID, t.Epoch, t.StartedAt = "running", a.NodeID, a.Epoch, now.UnixMilli()
			t.RecalledMemoryIDs = nil
			t.Attempt++
		}
		return crewJSON(ctx, tx, t.CrewTurnExecution, "UPDATE crew_turns SET execution=? WHERE account=? AND id=?", account, id)
	})
	if err == nil && wakeCanceled {
		err = ErrCrewConflict
	}
	if err == nil && overBudget {
		err = ErrCrewBudget
	}
	return t, err
}

// FinishCrewTurn compares the claimed attempt and authority. A successor can
// interrupt an older attempt but cannot record its output on that attempt's behalf.
func (s *Store) FinishCrewTurn(ctx context.Context, account, id string, epoch int64, attempt int, result CrewTurnExecution, now time.Time) (CrewTurn, error) {
	return s.finishCrewTurn(ctx, account, id, epoch, attempt, result, now, nil)
}

// FinishCrewTurnAndAppend commits a turn's public output with its final state.
func (s *Store) FinishCrewTurnAndAppend(ctx context.Context, account, id string, epoch int64, attempt int, result CrewTurnExecution, now time.Time, item CrewItem) (CrewTurn, error) {
	return s.finishCrewTurn(ctx, account, id, epoch, attempt, result, now, &item)
}

func (s *Store) finishCrewTurn(ctx context.Context, account, id string, epoch int64, attempt int, result CrewTurnExecution, now time.Time, item *CrewItem) (CrewTurn, error) {
	var t CrewTurn
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, a CrewAuthority) error {
		if epoch != a.Epoch {
			return ErrCrewUnavailable
		}
		var err error
		t, err = scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if t.Attempt != attempt || t.Epoch != epoch && result.Status != "interrupted" || t.Status != "running" && t.Status != "needs_you" {
			return ErrCrewConflict
		}
		if !slices.Contains([]string{"needs_you", "completed", "failed", "interrupted", "canceled"}, result.Status) {
			return ErrCrewInvalid
		}
		if item != nil {
			if t.Epoch != epoch {
				return ErrCrewConflict
			}
			item.ThreadID, item.AuthorKind, item.AuthorID = t.ThreadID, "agent", t.AgentID
			appended, _, err := appendCrewItem(ctx, tx, account, *item)
			if err != nil {
				return err
			}
			if result.Status == "completed" && item.Kind == "message" {
				receipt := result.Receipt
				if receipt == nil {
					receipt = t.Receipt
				}
				if err := recordCrewMemoryUse(ctx, tx, account, t, appended, receipt, now); err != nil {
					return err
				}
			}
		}
		t.Status = result.Status
		t.Visible = t.Visible || result.Visible || item != nil
		if t.Status != "needs_you" {
			t.EndedAt = now.UnixMilli()
		}
		if result.SessionID != "" {
			t.SessionID = result.SessionID
		}
		if result.Receipt != nil {
			t.Receipt = result.Receipt
		}
		t.Usage = result.Usage
		if err := finishCrewWakeTurn(ctx, tx, account, t, result.Visible || item != nil); err != nil {
			return err
		}
		t.Rev++
		return crewJSON(ctx, tx, t.CrewTurnExecution, "UPDATE crew_turns SET execution=? WHERE account=? AND id=?", account, id)
	})
	return t, err
}

func (s *Store) StopCrewThread(ctx context.Context, account, thread string, now time.Time) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		row, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, thread))
		if err != nil {
			return err
		}
		if row.ArchivedAt != 0 {
			return nil
		}
		return stopCrewThread(ctx, tx, account, thread, now)
	})
}

func stopCrewThread(ctx context.Context, tx *sql.Tx, account, thread string, now time.Time) error {
	if _, err := tx.ExecContext(ctx, "UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,'$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND thread_id=? AND json_extract(execution,'$.status') IN ('queued','running','needs_you')", now.UnixMilli(), account, thread); err != nil {
		return err
	}
	notice, err := crewChainNotice(ctx, tx, account, thread)
	if errors.Is(err, ErrCrewNotFound) {
		return nil
	}
	if err != nil {
		return err
	}
	if !strings.HasPrefix(notice.OpID, "cap:") {
		return nil
	}
	if _, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", account, thread, "continue:"+notice.ID)); err == nil {
		return nil
	} else if !errors.Is(err, ErrCrewNotFound) {
		return err
	}
	_, _, err = appendCrewItem(ctx, tx, account, CrewItem{ThreadID: thread, AuthorKind: "system", Kind: "notice", Body: json.RawMessage(`{"text":"Stopped"}`), OpID: "stopped:" + notice.ID})
	return err
}

// ArchiveCrewThread cancels pending work and archives its thread in the same commit.
func (s *Store) ArchiveCrewThread(ctx context.Context, account, thread string, now time.Time) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		row, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, thread))
		if err != nil {
			return err
		}
		if row.ArchivedAt != 0 {
			return nil
		}
		if err := stopCrewThread(ctx, tx, account, thread, now); err != nil {
			return err
		}
		row.ArchivedAt, row.Rev = now.UnixMilli(), row.Rev+1
		return crewJSON(ctx, tx, row, "UPDATE crew_threads SET spec=? WHERE account=? AND id=?", account, thread)
	})
}
