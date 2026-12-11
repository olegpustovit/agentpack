package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/olegpustovit/agentpack/internal/crew"
)

type crewBindingKey struct{}

const crewFollowUpNoticePrefix = "queued-follow-up:"

// WithCrewBinding fences every crewWrite made on behalf of an MCP attempt.
func WithCrewBinding(ctx context.Context, b crew.Binding) context.Context {
	return context.WithValue(ctx, crewBindingKey{}, b)
}

func checkCrewWriteBinding(ctx context.Context, tx *sql.Tx, account string) error {
	b, ok := ctx.Value(crewBindingKey{}).(crew.Binding)
	if !ok {
		return nil
	}
	if account != b.AccountID {
		return ErrCrewNotFound
	}
	return checkCrewBinding(ctx, tx, b)
}

func checkCrewBinding(ctx context.Context, tx *sql.Tx, b crew.Binding) error {
	t, err := scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", b.AccountID, b.TurnID))
	if err != nil {
		return err
	}
	if t.ThreadID != b.ThreadID || t.AgentID != b.AgentID || t.Status != "running" || t.Attempt != b.Attempt {
		return fmt.Errorf("%w: %w", ErrCrewNotFound, crew.ErrNoActiveTurn)
	}
	thread, err := crewWritableThread(ctx, tx, b.AccountID, b.ThreadID, false)
	if err != nil {
		return err
	}
	if thread.ArchivedAt != 0 {
		return ErrCrewNotFound
	}
	_, err = crewActiveMember(ctx, tx, b.AccountID, b.ThreadID, b.AgentID)
	return err
}

func (s *Store) ValidateCrewBinding(ctx context.Context, b crew.Binding) error {
	return Transaction(ctx, s.Reader, func(tx *sql.Tx) error {
		return checkCrewBinding(ctx, tx, b)
	})
}

type CrewPendingTurn struct {
	Account string
	CrewTurn
}

func (s *Store) CrewPendingTurns(ctx context.Context) ([]CrewPendingTurn, error) {
	return crewList(ctx, s.Reader, func(row crewScanner) (CrewPendingTurn, error) {
		var p CrewPendingTurn
		err := scanCrewJSON(row, &p.CrewTurnExecution, &p.Account, &p.ID, &p.ThreadID, &p.AgentID, &p.TriggerSeq, &p.ChainRoot, &p.ChainDepth)
		return p, err
	}, "SELECT account,id,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution FROM crew_turns WHERE json_extract(execution,'$.status') IN ('queued','running')"+crewAccount+" AND thread_id IN (SELECT id FROM crew_threads WHERE node_id="+LocalNodeSQL+") ORDER BY CASE json_extract(execution,'$.status') WHEN 'running' THEN 0 ELSE 1 END, chain_depth>1 DESC, trigger_seq,id")
}

func (s *Store) CrewItem(ctx context.Context, account, thread string, seq int64) (CrewItem, error) {
	return scanCrewItem(s.Reader.QueryRowContext(ctx, crewItems+" AND seq=?", account, thread, seq))
}

func (s *Store) CrewItemByOp(ctx context.Context, account, thread, op string) (CrewItem, error) {
	return scanCrewItem(s.Reader.QueryRowContext(ctx, crewItems+" AND op_id=?", account, thread, op))
}

func (s *Store) CrewTail(ctx context.Context, account, thread string, first, last int64, limit int) ([]CrewItem, error) {
	// Queue acknowledgments belong in the transcript. The thread preview and prompt use the original post.
	return crewList(ctx, s.Reader, scanCrewItem, crewItems+" AND seq>=? AND seq<=? AND NOT (author_kind='system' AND kind='notice' AND op_id GLOB ?) ORDER BY seq DESC LIMIT ?", account, thread, first, last, crewFollowUpNoticePrefix+"*", limit)
}

func (s *Store) CrewOpenQuestions(ctx context.Context, account, thread string) ([]CrewItem, error) {
	return crewOpenQuestions(ctx, s.Reader, account, thread)
}

func crewOpenQuestions(ctx context.Context, db crewQueryer, account, thread string) ([]CrewItem, error) {
	return crewList(ctx, db, scanCrewItem, crewItems+" AND kind='question' AND op_id IN (SELECT 'question:'||id FROM crew_turns WHERE account=? AND thread_id=? AND json_extract(execution,'$.status')='needs_you') ORDER BY seq DESC", account, thread, account, thread)
}

// AnswerCrewQuestion closes the exact outstanding question and orders its reply atomically.
func (s *Store) AnswerCrewQuestion(ctx context.Context, account string, item CrewItem) (CrewItem, CrewTurn, error) {
	var out CrewItem
	var turn CrewTurn
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		var replay bool
		var err error
		out, replay, err = appendCrewItem(ctx, tx, account, item)
		if err != nil {
			return err
		}
		if replay {
			turn, err = scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", account, "route:"+out.ID))
			return err
		}
		q, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=? AND kind='question'", account, item.ThreadID, item.ReplyTo))
		if err != nil {
			return err
		}
		t, err := scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND thread_id=? AND 'question:'||id=?", account, item.ThreadID, q.OpID))
		if err != nil {
			return err
		}
		if t.Status != "needs_you" {
			return ErrCrewConflict
		}
		t.Status, t.EndedAt, t.Rev = "completed", time.Now().UnixMilli(), t.Rev+1
		if err := crewJSON(ctx, tx, t.CrewTurnExecution, "UPDATE crew_turns SET execution=? WHERE account=? AND id=?", account, t.ID); err != nil {
			return err
		}
		turn, err = enqueueCrewTurn(ctx, tx, account, CrewTurn{ID: "route:" + out.ID, ThreadID: out.ThreadID, AgentID: t.AgentID, TriggerSeq: out.Seq})
		return err
	})
	return out, turn, err
}

func (s *Store) SaveCrewReceipt(ctx context.Context, b crew.Binding, sessionID string, receipt json.RawMessage) error {
	return s.crewWrite(WithCrewBinding(ctx, b), b.AccountID, func(tx *sql.Tx) error {
		_, err := tx.ExecContext(ctx, "UPDATE crew_turns SET execution=json_set(execution,'$.receipt',json(?),'$.session_id',?,'$.rev',json_extract(execution,'$.rev')+1) WHERE id=? AND account=?", string(receipt), sessionID, b.TurnID, b.AccountID)
		return err
	})
}

// CancelCrewQueued drops work whose thread or membership was removed before admission.
func (s *Store) CancelCrewQueued(ctx context.Context, account, id string) error {
	return s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		_, err := tx.ExecContext(ctx, "UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,'$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued' AND thread_id IN (SELECT id FROM crew_threads WHERE node_id="+LocalNodeSQL+")", time.Now().UnixMilli(), account, id)
		return err
	})
}

func (s *Store) CrewChainNotice(ctx context.Context, account, thread string) (CrewItem, error) {
	return crewChainNotice(ctx, s.Reader, account, thread)
}

func crewChainNotice(ctx context.Context, db crewQueryer, account, thread string) (CrewItem, error) {
	return scanCrewItem(db.QueryRowContext(ctx, crewItems+" AND kind='notice' AND (op_id LIKE 'cap:%' OR op_id LIKE 'stopped:%') ORDER BY seq DESC LIMIT 1", account, thread))
}

// RouteCrewMessage orders a new owner post against the same snapshot used for its append.
func (s *Store) RouteCrewMessage(ctx context.Context, account string, item CrewItem, choose func([]string, CrewItem, []CrewItem, string) (string, error)) (CrewItem, CrewTurn, error) {
	return s.appendItemAndRoute(ctx, account, item, CrewTurn{}, func(tx *sql.Tx, saved CrewItem) (string, error) {
		thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, item.ThreadID))
		if err != nil {
			return "", err
		}
		var reply CrewItem
		if item.ReplyTo > 0 {
			reply, err = scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, item.ThreadID, item.ReplyTo))
			if err != nil {
				return "", err
			}
		}
		var questions []CrewItem
		if len(item.To) == 0 && reply.AuthorKind != "agent" {
			questions, err = crewOpenQuestions(ctx, tx, account, item.ThreadID)
			if err != nil {
				return "", err
			}
		}
		agent, err := choose(item.To, reply, questions, thread.Lead)
		if err != nil {
			return "", err
		}
		// A follow-up to an agent with an active Build is steered there and acknowledged by the service.
		if _, building, err := crewActiveBuild(ctx, tx, account, saved.ThreadID, agent); err != nil || building {
			return agent, err
		}
		active, err := crewThreadRunning(ctx, tx, account, saved.ThreadID)
		if err != nil || !active {
			return agent, err
		}
		_, _, err = appendCrewItem(ctx, tx, account, CrewItem{
			ThreadID: saved.ThreadID, AuthorKind: "system", Kind: "notice",
			OpID: crewFollowUpNoticePrefix + saved.ID, ReplyTo: saved.Seq,
			Body: json.RawMessage(`{"text":"Follow-up received."}`),
		})
		return agent, err
	})
}

// Build result rows can supersede an earlier row for the same session.
const crewLatestBuild = ` AND NOT EXISTS (SELECT 1 FROM crew_items AS newer WHERE newer.account=crew_items.account AND newer.thread_id=crew_items.thread_id
    AND newer.kind='build' AND newer.seq>crew_items.seq AND newer.seq<=? AND json_extract(newer.body,'$.session_id')=json_extract(crew_items.body,'$.session_id'))`

// crewActiveBuild returns the agent's newest active coordinator Build in the thread.
func crewActiveBuild(ctx context.Context, db crewQueryer, account, thread, agent string) (CrewBuild, bool, error) {
	var build CrewBuild
	var body string
	err := db.QueryRowContext(ctx, `SELECT body FROM crew_items WHERE account=? AND thread_id=? AND kind='build'
    AND json_type(body,'$.session_id')='text' AND json_extract(body,'$.session_id')<>''
    AND coalesce(nullif(json_extract(body,'$.agent_id'),''), CASE WHEN author_kind='agent' THEN author_id END)=?
    AND json_extract(body,'$.state') IN ('unknown','starting','working','needs_you')`+crewLatestBuild+` ORDER BY seq DESC LIMIT 1`,
		account, thread, agent, int64(1<<63-1)).Scan(&body)
	if errors.Is(err, sql.ErrNoRows) {
		return build, false, nil
	}
	if err == nil {
		err = json.Unmarshal([]byte(body), &build)
	}
	return build, err == nil, err
}

func (s *Store) CrewActiveBuild(ctx context.Context, account, thread, agent string) (CrewBuild, bool, error) {
	return crewActiveBuild(ctx, s.Reader, account, thread, agent)
}

// SaveCrewSteer records a follow-up's delivery on its still-queued turn, so its prompt can report it.
func (s *Store) SaveCrewSteer(ctx context.Context, account, turn string, steer CrewSteer) error {
	body, err := json.Marshal(steer)
	if err != nil {
		return err
	}
	return s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		_, err := tx.ExecContext(ctx, "UPDATE crew_turns SET execution=json_set(execution,'$.steer',json(?),'$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued' AND json_extract(execution,'$.steer') IS NULL",
			string(body), account, turn)
		return err
	})
}

// CrewBuildItems returns the most recent visible state of each linked build.
func (s *Store) CrewBuildItems(ctx context.Context, account, thread string, first, last int64, limit int) ([]CrewItem, error) {
	return crewList(ctx, s.Reader, scanCrewItem, crewItems+` AND kind='build' AND seq>=? AND seq<=?
  AND json_type(body,'$.session_id')='text'`+crewLatestBuild+` ORDER BY seq DESC LIMIT ?`, account, thread, first, last, last, limit)
}

func (s *Store) CrewPendingBuildRequests(ctx context.Context, account, thread string) (int, error) {
	var count int
	err := s.Reader.QueryRowContext(ctx, "SELECT count(*) FROM crew_items WHERE account=? AND thread_id=?"+crewAccount+`
  AND kind='build_request' AND coalesce(json_extract(body,'$.answered'),0)=0
  AND json_extract(body,'$.decision') IS NULL
  AND NOT EXISTS (SELECT 1 FROM crew_items AS answer WHERE answer.account=crew_items.account AND answer.thread_id=crew_items.thread_id
   AND answer.kind='answer' AND answer.reply_to=crew_items.seq)`, account, thread).Scan(&count)
	return count, err
}
