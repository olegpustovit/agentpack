package state

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/olegpustovit/agentpack/internal/crew"
)

const crewMemoryIndexDDL = `
DROP TRIGGER IF EXISTS crew_fts_insert;
DROP TRIGGER IF EXISTS crew_fts_update;
DROP TRIGGER IF EXISTS crew_fts_delete;
CREATE VIRTUAL TABLE crew_memory_fts USING fts5(id UNINDEXED, text, source_quote);
INSERT INTO crew_memory_fts(rowid,id,text,source_quote)
 SELECT rowid,id,text,source_quote FROM crew_memories WHERE json_extract(state,'$.status')='active';
CREATE TRIGGER crew_fts_insert AFTER INSERT ON crew_memories
 WHEN json_extract(NEW.state,'$.status')='active' BEGIN
 INSERT INTO crew_memory_fts(rowid,id,text,source_quote) VALUES(NEW.rowid,NEW.id,NEW.text,NEW.source_quote);
END;
CREATE TRIGGER crew_fts_update AFTER UPDATE OF state,text,source_quote ON crew_memories
 WHEN json_extract(OLD.state,'$.status')='active' OR json_extract(NEW.state,'$.status')='active' BEGIN
 DELETE FROM crew_memory_fts WHERE rowid=OLD.rowid;
 INSERT INTO crew_memory_fts(rowid,id,text,source_quote) SELECT NEW.rowid,NEW.id,NEW.text,NEW.source_quote
  WHERE json_extract(NEW.state,'$.status')='active';
END;
CREATE TRIGGER crew_fts_delete AFTER DELETE ON crew_memories
 WHEN json_extract(OLD.state,'$.status')='active' BEGIN
 DELETE FROM crew_memory_fts WHERE rowid=OLD.rowid;
END;`

// Both indexes are local-only and rebuilt from the replicated rows when missing.
const crewItemsIndexDDL = `
DROP TRIGGER IF EXISTS crew_items_fts_insert;
DROP TRIGGER IF EXISTS crew_items_fts_delete;
CREATE VIRTUAL TABLE crew_items_fts USING fts5(text);
INSERT INTO crew_items_fts(rowid,text) SELECT rowid,json_extract(body,'$.text') FROM crew_items
 WHERE kind='message' AND json_valid(body) AND json_type(body,'$.text')='text';
CREATE TRIGGER crew_items_fts_insert AFTER INSERT ON crew_items
 WHEN NEW.kind='message' AND json_valid(NEW.body) AND json_type(NEW.body,'$.text')='text' BEGIN
 INSERT INTO crew_items_fts(rowid,text) VALUES(NEW.rowid,json_extract(NEW.body,'$.text'));
END;
CREATE TRIGGER crew_items_fts_delete AFTER DELETE ON crew_items
 WHEN OLD.kind='message' BEGIN
 DELETE FROM crew_items_fts WHERE rowid=OLD.rowid;
END;`

func ensureCrewMemoryIndex(ctx context.Context, db *sql.DB) error {
	for _, index := range []struct{ table, ddl string }{{"crew_memory_fts", crewMemoryIndexDDL}, {"crew_items_fts", crewItemsIndexDDL}} {
		exists := "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='" + index.table + "' AND type='table')"
		var ok bool
		if err := db.QueryRowContext(ctx, exists).Scan(&ok); err != nil {
			return err
		} else if ok {
			continue
		}
		err := Transaction(ctx, db, func(tx *sql.Tx) error {
			if err := tx.QueryRowContext(ctx, exists).Scan(&ok); err != nil || ok {
				return err
			}
			_, err := tx.ExecContext(ctx, index.ddl)
			return err
		})
		if err != nil {
			return err
		}
	}
	return nil
}

type CrewMemory struct {
	ID           string `json:"id"`
	Scope        string `json:"scope"`
	ScopeID      string `json:"scope_id"`
	Kind         string `json:"kind"`
	Text         string `json:"text"`
	Stated       bool   `json:"stated"`
	Supersedes   string `json:"supersedes"`
	Author       string `json:"author"`
	SourceThread string `json:"source_thread"`
	SourceSeq    int64  `json:"source_seq"`
	SourceQuote  string `json:"source_quote"`
	ValidFrom    int64  `json:"valid_from"`
	RecordedAt   int64  `json:"recorded_at"`
	Uses         int64  `json:"uses"`
	CrewMemoryState
}

type CrewMemoryState struct {
	Status          string `json:"status"`
	Pinned          bool   `json:"pinned"`
	ValidTo         int64  `json:"valid_to"`
	Rev             int64  `json:"rev"`
	ForgetRequested bool   `json:"forget_requested,omitempty"`
}

type CrewMemoryScope struct {
	Scope string
	ID    string
}

const crewMemoryColumns = "id,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at,coalesce((SELECT uses FROM crew_memory_use WHERE id=crew_memories.id),0),state"
const crewMemories = "SELECT " + crewMemoryColumns + " FROM crew_memories WHERE account=?" + crewAccount

func scanCrewMemory(row crewScanner) (CrewMemory, error) {
	var m CrewMemory
	err := scanCrewJSON(row, &m.CrewMemoryState, &m.ID, &m.Scope, &m.ScopeID, &m.Kind, &m.Text, &m.Stated, &m.Supersedes, &m.Author, &m.SourceThread, &m.SourceSeq, &m.SourceQuote, &m.ValidFrom, &m.RecordedAt, &m.Uses)
	return m, err
}

func (s *Store) CrewMemories(ctx context.Context, account string, scope CrewMemoryScope, status string) ([]CrewMemory, error) {
	return crewList(ctx, s.Reader, scanCrewMemory, crewMemories+" AND (?='' OR scope=?) AND (?='' OR scope_id=?) AND (?='' OR json_extract(state,'$.status')=?) ORDER BY recorded_at DESC,id", account, scope.Scope, scope.Scope, scope.ID, scope.ID, status, status)
}

// SearchCrewMemories searches only the scopes the caller authorizes for this
// turn. The canonical row must still be active even if the local index is stale.
func (s *Store) SearchCrewMemories(ctx context.Context, account, query string, scopes []CrewMemoryScope, limit int) ([]CrewMemory, error) {
	return searchCrewMemories(ctx, s.Reader, account, query, scopes, limit, false)
}

func searchCrewMemories(ctx context.Context, db crewQueryer, account, query string, scopes []CrewMemoryScope, limit int, related bool) ([]CrewMemory, error) {
	words := strings.Fields(query)
	if len(words) == 0 || len(scopes) == 0 {
		return []CrewMemory{}, nil
	}
	if len(query) > 4096 || len(scopes) > 64 {
		return nil, ErrCrewInvalid
	}
	for i, word := range words {
		words[i] = `"` + strings.ReplaceAll(word, `"`, `""`) + `"`
	}
	op, filter := " AND ", ""
	if related {
		// Keep the generated FTS expression shallow even for a long owner post.
		words = words[:min(len(words), 64)]
		op, filter = " OR ", " AND NOT (json_extract(state,'$.pinned')=1 OR kind='preference')"
	}
	where, args := crewMemoryAudience(scopes, account)
	args = append([]any{strings.Join(words, op)}, args...)
	args = append(args, min(max(limit, 1), 100))
	return crewList(ctx, db, scanCrewMemory, "SELECT "+crewMemoryColumns+" FROM crew_memories"+
		" JOIN (SELECT rowid AS memory_rowid,id AS indexed_id,rank FROM crew_memory_fts WHERE crew_memory_fts MATCH ?) AS hits ON crew_memories.rowid=hits.memory_rowid AND crew_memories.id=hits.indexed_id"+
		" WHERE "+where+filter+" ORDER BY hits.rank,stated DESC,id LIMIT ?", args...)
}

func crewMemoryAudience(scopes []CrewMemoryScope, account string) (string, []any) {
	now := time.Now().UnixMilli()
	args := []any{account, now, now}
	filters := make([]string, 0, len(scopes))
	for _, scope := range scopes {
		filters = append(filters, "(scope=? AND scope_id=?)")
		args = append(args, scope.Scope, scope.ID)
	}
	return "account=?" + crewAccount + " AND json_extract(state,'$.status')='active' AND valid_from<=? AND (json_extract(state,'$.valid_to')=0 OR json_extract(state,'$.valid_to')>?) AND (" + strings.Join(filters, " OR ") + ")", args
}

func crewMemoryScopes(ctx context.Context, tx *sql.Tx, account, threadID, agentID string) (CrewThread, []CrewMemoryScope, error) {
	thread, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, threadID))
	if err != nil {
		return CrewThread{}, nil, err
	}
	if thread.ArchivedAt != 0 {
		return CrewThread{}, nil, ErrCrewConflict
	}
	if _, err := crewActiveMember(ctx, tx, account, threadID, agentID); err != nil {
		return CrewThread{}, nil, err
	}
	var count int
	if err := tx.QueryRowContext(ctx, "SELECT count(*) FROM crew_members WHERE account=? AND thread_id=? AND json_extract(spec,'$.active')=1", account, threadID).Scan(&count); err != nil {
		return CrewThread{}, nil, err
	}
	scopes := []CrewMemoryScope{{Scope: "owner"}, {Scope: "thread", ID: threadID}}
	if thread.ProjectKey != "" {
		scopes = append(scopes, CrewMemoryScope{Scope: "project", ID: thread.ProjectKey})
	}
	if count == 1 {
		scopes = append(scopes, CrewMemoryScope{Scope: "agent", ID: agentID})
	}
	return thread, scopes, nil
}

func (s *Store) CrewPromptMemories(ctx context.Context, account, threadID, agentID, query string) (priority, related []CrewMemory, err error) {
	err = Transaction(ctx, s.Reader, func(tx *sql.Tx) error {
		_, scopes, err := crewMemoryScopes(ctx, tx, account, threadID, agentID)
		if err != nil {
			return err
		}
		where, args := crewMemoryAudience(scopes, account)
		priority, err = crewList(ctx, tx, scanCrewMemory, "SELECT "+crewMemoryColumns+" FROM crew_memories WHERE "+where+
			" AND (json_extract(state,'$.pinned')=1 OR kind='preference') ORDER BY json_extract(state,'$.pinned') DESC, stated DESC, recorded_at DESC,id", args...)
		if err != nil {
			return err
		}
		related, err = searchCrewMemories(ctx, tx, account, query, scopes, 5, true)
		return err
	})
	return
}

func (s *Store) ValidateCrewPromptMemories(ctx context.Context, account, threadID, agentID string, ids []string) error {
	return Transaction(ctx, s.Reader, func(tx *sql.Tx) error {
		_, scopes, err := crewMemoryScopes(ctx, tx, account, threadID, agentID)
		if err != nil {
			return err
		}
		where, args := crewMemoryAudience(scopes, account)
		for _, id := range ids {
			var visible bool
			if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM crew_memories WHERE "+where+" AND id=?)", append(args, id)...).Scan(&visible); err != nil {
				return err
			}
			if !visible {
				return ErrCrewConflict
			}
		}
		return nil
	})
}

func crewMemoryTurn(ctx context.Context, tx *sql.Tx, b crew.Binding) (CrewTurn, CrewThread, []CrewMemoryScope, error) {
	t, err := scanCrewTurn(tx.QueryRowContext(ctx, crewTurns+" AND id=?", b.AccountID, b.TurnID))
	if err != nil {
		return CrewTurn{}, CrewThread{}, nil, err
	}
	if !b.Valid() || t.ThreadID != b.ThreadID || t.AgentID != b.AgentID || t.Attempt != b.Attempt || t.Status != "running" {
		return CrewTurn{}, CrewThread{}, nil, ErrCrewConflict
	}
	if _, err := crewWritableThread(ctx, tx, b.AccountID, b.ThreadID, false); err != nil {
		return CrewTurn{}, CrewThread{}, nil, err
	}
	thread, scopes, err := crewMemoryScopes(ctx, tx, b.AccountID, b.ThreadID, b.AgentID)
	return t, thread, scopes, err
}

// CrewHistoryHit is a past message of a thread the agent belongs to.
type CrewHistoryHit struct {
	ThreadID string `json:"thread_id"`
	Seq      int64  `json:"seq"`
	Excerpt  string `json:"excerpt"`
}

// searchCrewHistory sees only what the agent's prompts could: active member
// threads that are not archived, from the seq the agent joined at. The turn's
// own trigger and anything after it are left out.
func searchCrewHistory(ctx context.Context, tx *sql.Tx, account string, t CrewTurn, query string) ([]CrewHistoryHit, error) {
	words := strings.Fields(query)
	words = words[:min(len(words), 64)]
	if len(words) == 0 {
		return []CrewHistoryHit{}, nil
	}
	for i, word := range words {
		words[i] = `"` + strings.ReplaceAll(word, `"`, `""`) + `"`
	}
	hits, err := crewList(ctx, tx, func(row crewScanner) (CrewHistoryHit, error) {
		var h CrewHistoryHit
		err := row.Scan(&h.ThreadID, &h.Seq, &h.Excerpt)
		return h, err
	}, `SELECT i.thread_id,i.seq,snippet(crew_items_fts,0,'','','…',40) FROM crew_items_fts
 JOIN crew_items i ON i.rowid=crew_items_fts.rowid
 JOIN crew_members m ON m.account=i.account AND m.thread_id=i.thread_id AND m.agent_id=? AND json_extract(m.spec,'$.active')=1 AND i.seq>=json_extract(m.spec,'$.joined_seq')
 JOIN crew_threads th ON th.account=i.account AND th.id=i.thread_id AND json_extract(th.spec,'$.archived_at')=0
 WHERE crew_items_fts MATCH ? AND i.account=? AND NOT (i.thread_id=? AND i.seq>=?) ORDER BY rank LIMIT 5`,
		t.AgentID, strings.Join(words, " AND "), account, t.ThreadID, t.TriggerSeq)
	for i := range hits {
		hits[i].Excerpt = boundedUTF8(hits[i].Excerpt, 300)
	}
	return hits, err
}

func boundedUTF8(s string, n int) string {
	if len(s) > n {
		s = s[:n]
	}
	return strings.ToValidUTF8(s, "")
}

func (s *Store) RecallCrewMemory(ctx context.Context, b crew.Binding, query, scope string) ([]CrewMemory, []CrewHistoryHit, error) {
	var found []CrewMemory
	var history []CrewHistoryHit
	err := s.crewWrite(ctx, b.AccountID, func(tx *sql.Tx) error {
		t, _, scopes, err := crewMemoryTurn(ctx, tx, b)
		if err != nil {
			return err
		}
		if scope != "" {
			scopes = slices.DeleteFunc(scopes, func(s CrewMemoryScope) bool { return s.Scope != scope })
		}
		if scope == "" || scope == "thread" {
			if history, err = searchCrewHistory(ctx, tx, b.AccountID, t, query); err != nil {
				return err
			}
		}
		found, err = searchCrewMemories(ctx, tx, b.AccountID, query, scopes, 5, false)
		if err != nil || len(found) == 0 {
			return err
		}
		before := len(t.RecalledMemoryIDs)
		for _, m := range found {
			if !slices.Contains(t.RecalledMemoryIDs, m.ID) {
				t.RecalledMemoryIDs = append(t.RecalledMemoryIDs, m.ID)
			}
		}
		if len(t.RecalledMemoryIDs) > 128 {
			return crewInvalid("recalled memories")
		}
		if len(t.RecalledMemoryIDs) == before {
			return nil
		}
		t.Rev++
		return crewJSON(ctx, tx, t.CrewTurnExecution, "UPDATE crew_turns SET execution=? WHERE account=? AND id=?", b.AccountID, t.ID)
	})
	return found, history, err
}

// SaveCrewSkill runs write inside the transaction of a live turn, after the
// secret check, then records the save in the thread. A replayed call is a no-op.
func (s *Store) SaveCrewSkill(ctx context.Context, b crew.Binding, name string, check CrewMemoryCheck, texts []string, write func() error) error {
	return s.crewWrite(ctx, b.AccountID, func(tx *sql.Tx) error {
		t, _, _, err := crewMemoryTurn(ctx, tx, b)
		if err != nil {
			return err
		}
		if err := check(ctx, tx, b.AccountID, texts...); err != nil {
			return err
		}
		if err := write(); err != nil {
			return err
		}
		op := fmt.Sprintf("memory:skill:%x", sha256.Sum256([]byte(t.ID+":"+name)))
		return appendCrewMemoryItem(ctx, tx, b.AccountID, t, op, crewMemoryItem{Action: "skill_saved", Name: name})
	})
}

// RememberCrewMemory binds the source and item to a current turn. classify
// interprets only the canonical trigger's text and returns a verbatim excerpt.
func (s *Store) RememberCrewMemory(ctx context.Context, b crew.Binding, m CrewMemory, classify func(CrewItem) string, check CrewMemoryCheck) (CrewMemory, error) {
	err := s.crewWrite(ctx, b.AccountID, func(tx *sql.Tx) error {
		t, thread, _, err := crewMemoryTurn(ctx, tx, b)
		if err != nil {
			return err
		}
		switch m.Scope {
		case "thread":
			m.ScopeID = t.ThreadID
		case "agent":
			m.ScopeID = t.AgentID
		case "project":
			m.ScopeID = thread.ProjectKey
		}
		trigger, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", b.AccountID, t.ThreadID, t.TriggerSeq))
		if err != nil {
			return err
		}
		m.SourceThread, m.SourceSeq = t.ThreadID, t.TriggerSeq
		m.Author, m.Status = t.AgentID, "proposed"
		m.SourceQuote = classify(trigger)
		m.Stated = m.SourceQuote != ""
		// An agent's own notes need no approval; the owner can still forget them.
		if m.Stated || m.Scope == "agent" {
			m.Status = "active"
		}
		key, err := json.Marshal([]string{t.AgentID, m.Scope, m.ScopeID, m.Kind, m.Text, m.Supersedes})
		if err != nil {
			return err
		}
		op := fmt.Sprintf("memory:remember:%x", sha256.Sum256(append([]byte(t.ID+":"), key...)))
		prev, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", b.AccountID, t.ThreadID, op))
		if err == nil {
			var body crewMemoryItem
			if err := json.Unmarshal(prev.Body, &body); err != nil {
				return err
			}
			m, err = scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", b.AccountID, body.ID))
			return err
		}
		if !errors.Is(err, ErrCrewNotFound) {
			return err
		}
		if m.Status == "active" {
			if err := checkCrewMemoryForgotten(ctx, tx, b.AccountID, m); err != nil {
				return err
			}
		}
		m, err = addCrewMemory(ctx, tx, b.AccountID, m, check)
		if err != nil {
			return err
		}
		action := "proposed"
		if m.Status == "active" {
			action = "saved"
		}
		return appendCrewMemoryItem(ctx, tx, b.AccountID, t, op, crewMemoryItem{ID: m.ID, Action: action})
	})
	return m, err
}

type crewMemoryItem struct {
	ID     string `json:"memory_id,omitempty"`
	Action string `json:"action"`
	Reason string `json:"reason,omitempty"`
	Name   string `json:"name,omitempty"`
}

func appendCrewMemoryItem(ctx context.Context, tx *sql.Tx, account string, t CrewTurn, op string, body crewMemoryItem) error {
	raw, err := json.Marshal(body)
	if err != nil {
		return err
	}
	_, _, err = appendCrewItem(ctx, tx, account, CrewItem{ThreadID: t.ThreadID, AuthorKind: "agent", AuthorID: t.AgentID,
		Kind: "memory", ReplyTo: t.TriggerSeq, OpID: op, Body: raw})
	return err
}

func (s *Store) RequestCrewMemoryForget(ctx context.Context, b crew.Binding, id, reason string, check CrewMemoryCheck) error {
	if strings.TrimSpace(reason) == "" || len(reason) > 500 || !utf8.ValidString(reason) {
		return ErrCrewInvalid
	}
	return s.crewWrite(ctx, b.AccountID, func(tx *sql.Tx) error {
		t, _, scopes, err := crewMemoryTurn(ctx, tx, b)
		if err != nil {
			return err
		}
		where, args := crewMemoryAudience(scopes, b.AccountID)
		m, err := scanCrewMemory(tx.QueryRowContext(ctx, "SELECT "+crewMemoryColumns+" FROM crew_memories WHERE "+where+" AND id=?", append(args, id)...))
		if err != nil {
			return err
		}
		if check != nil {
			if err := check(ctx, tx, b.AccountID, m.Text, m.SourceQuote, reason); err != nil {
				return err
			}
		}
		op := fmt.Sprintf("memory:forget:%x", sha256.Sum256([]byte(t.ID+":"+id)))
		_, err = scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND op_id=?", b.AccountID, t.ThreadID, op))
		if err == nil || m.ForgetRequested {
			return nil
		}
		if !errors.Is(err, ErrCrewNotFound) {
			return err
		}
		m.ForgetRequested = true
		if err := setCrewMemory(ctx, tx, b.AccountID, m); err != nil {
			return err
		}
		return appendCrewMemoryItem(ctx, tx, b.AccountID, t, op, crewMemoryItem{ID: id, Action: "forget_requested", Reason: reason})
	})
}

func checkCrewMemoryForgotten(ctx context.Context, tx *sql.Tx, account string, m CrewMemory) error {
	var found bool
	err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM crew_memories WHERE account=? AND scope=? AND scope_id=? AND text=? AND json_extract(state,'$.status')='forgotten')",
		account, m.Scope, m.ScopeID, m.Text).Scan(&found)
	if err == nil && found {
		return ErrCrewConflict
	}
	return err
}

func recordCrewMemoryUse(ctx context.Context, tx *sql.Tx, account string, t CrewTurn, reply CrewItem, receipt json.RawMessage, now time.Time) error {
	var supplied struct {
		Memories []struct{ ID string } `json:"memories"`
	}
	if len(receipt) != 0 {
		if err := json.Unmarshal(receipt, &supplied); err != nil {
			return err
		}
	}
	if len(supplied.Memories)+len(t.RecalledMemoryIDs) == 0 {
		return nil
	}
	_, scopes, err := crewMemoryScopes(ctx, tx, account, t.ThreadID, t.AgentID)
	if err != nil {
		return err
	}
	where, args := crewMemoryAudience(scopes, account)
	var used, recalled []string
	seen := map[string]bool{}
	record := func(id string) (bool, error) {
		if seen[id] {
			return false, nil
		}
		seen[id] = true
		result, err := tx.ExecContext(ctx, "INSERT INTO crew_memory_use(id,uses,last_used) SELECT id,1,? FROM crew_memories WHERE "+where+" AND id=?"+
			" ON CONFLICT(id) DO UPDATE SET uses=uses+1,last_used=max(last_used,excluded.last_used)", append(append([]any{now.UnixMilli()}, args...), id)...)
		if err != nil {
			return false, err
		}
		count, err := result.RowsAffected()
		return count == 1, err
	}
	for _, entry := range supplied.Memories {
		ok, err := record(entry.ID)
		if err != nil {
			return err
		}
		if ok {
			used = append(used, entry.ID)
		}
	}
	for _, id := range t.RecalledMemoryIDs {
		ok, err := record(id)
		if err != nil {
			return err
		}
		if ok {
			recalled = append(recalled, id)
		}
	}
	if len(used)+len(recalled) == 0 {
		return nil
	}
	body, err := json.Marshal(struct {
		IDs      []string `json:"ids"`
		Recalled []string `json:"recalled,omitempty"`
	}{IDs: append(slices.Clone(used), recalled...), Recalled: recalled})
	if err != nil {
		return err
	}
	_, _, err = appendCrewItem(ctx, tx, account, CrewItem{ThreadID: t.ThreadID, AuthorKind: "system", Kind: "memory_used",
		ReplyTo: reply.Seq, OpID: "memory:used:" + reply.ID, Body: body})
	return err
}

// Forgetting is terminal for a memory ID, including across concurrent edits.
func crewMemoryStateWins(ctx context.Context, tx *sql.Tx, c receivedChange, newer bool) (bool, error) {
	var incoming CrewMemoryState
	text, _ := c.value.(string)
	if err := json.Unmarshal([]byte(text), &incoming); err != nil {
		return false, nil
	}
	var forgotten bool
	err := tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM crew_memories WHERE id=? AND json_extract(state,'$.status')='forgotten')`, c.keys[0]).Scan(&forgotten)
	if err != nil {
		return false, err
	}
	if forget := incoming.Status == "forgotten"; forget != forgotten {
		return forget, nil
	}
	return newer, nil
}

func setCrewMemory(ctx context.Context, tx *sql.Tx, account string, m CrewMemory) error {
	m.Rev++
	return crewJSON(ctx, tx, m.CrewMemoryState, "UPDATE crew_memories SET state=? WHERE account=? AND id=?", account, m.ID)
}

func supersedeCrewMemory(ctx context.Context, tx *sql.Tx, account string, next CrewMemory, at int64) error {
	prev, err := scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", account, next.Supersedes))
	if err != nil {
		return err
	}
	if prev.Scope != next.Scope || prev.ScopeID != next.ScopeID || prev.Status != "active" || prev.Stated && !next.Stated {
		return ErrCrewConflict
	}
	prev.Status, prev.ValidTo, prev.ForgetRequested = "superseded", at, false
	return setCrewMemory(ctx, tx, account, prev)
}

func (s *Store) AddCrewMemory(ctx context.Context, account string, m CrewMemory) (CrewMemory, error) {
	return s.SaveCrewMemory(ctx, account, m, nil)
}

// CrewMemoryCheck runs inside the transaction so a credential rotation cannot
// race the validation and commit of a memory.
type CrewMemoryCheck func(context.Context, *sql.Tx, string, ...string) error

func (s *Store) SaveCrewMemory(ctx context.Context, account string, m CrewMemory, check CrewMemoryCheck) (CrewMemory, error) {
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		var err error
		m, err = addCrewMemory(ctx, tx, account, m, check)
		return err
	})
	return m, err
}

func addCrewMemory(ctx context.Context, tx *sql.Tx, account string, m CrewMemory, check CrewMemoryCheck) (CrewMemory, error) {
	if strings.TrimSpace(m.Text) == "" || len(m.Text) > 500 || len(m.SourceQuote) > 300 || !utf8.ValidString(m.Text) || !utf8.ValidString(m.SourceQuote) ||
		!slices.Contains([]string{"owner", "agent", "project", "thread"}, m.Scope) || !slices.Contains([]string{"preference", "fact", "decision", "lesson"}, m.Kind) ||
		!slices.Contains([]string{"active", "proposed", "unsure"}, m.Status) || m.Author == "" {
		return CrewMemory{}, ErrCrewInvalid
	}
	now := time.Now().UnixMilli()
	m.ID, m.RecordedAt, m.Rev, m.ValidTo = rand.Text(), now, 1, 0
	if m.ValidFrom == 0 {
		m.ValidFrom = now
	}
	if check != nil {
		if err := check(ctx, tx, account, m.Text, m.SourceQuote); err != nil {
			return CrewMemory{}, err
		}
	}
	switch m.Scope {
	case "owner":
		if m.ScopeID != "" {
			return CrewMemory{}, ErrCrewInvalid
		}
	case "agent":
		if _, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, m.ScopeID)); err != nil {
			return CrewMemory{}, err
		}
	case "thread":
		if _, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, m.ScopeID)); err != nil {
			return CrewMemory{}, err
		}
	case "project":
		if m.ScopeID == "" {
			return CrewMemory{}, ErrCrewInvalid
		}
	}
	if m.SourceThread != "" || m.SourceSeq != 0 || m.SourceQuote != "" {
		if _, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, m.SourceThread, m.SourceSeq)); err != nil {
			return CrewMemory{}, err
		}
	}
	if m.Supersedes != "" {
		if m.Status == "active" {
			if err := supersedeCrewMemory(ctx, tx, account, m, now); err != nil {
				return CrewMemory{}, err
			}
		} else {
			prev, err := scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", account, m.Supersedes))
			if err != nil {
				return CrewMemory{}, err
			}
			if prev.Scope != m.Scope || prev.ScopeID != m.ScopeID {
				return CrewMemory{}, ErrCrewConflict
			}
		}
	}
	err := crewJSON(ctx, tx, m.CrewMemoryState, "INSERT INTO crew_memories(state,id,account,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", m.ID, account, m.Scope, m.ScopeID, m.Kind, m.Text, m.Stated, m.Supersedes, m.Author, m.SourceThread, m.SourceSeq, m.SourceQuote, m.ValidFrom, m.RecordedAt)
	return m, err
}

// ChangeCrewMemory never revives a forgotten sentence. Restoring a superseded
// version closes the active sentence elsewhere in that version family.
func (s *Store) ChangeCrewMemory(ctx context.Context, account, id, operation string, rev int64) (CrewMemory, error) {
	return s.UpdateCrewMemory(ctx, account, id, operation, "", &rev, nil)
}

func (s *Store) UpdateCrewMemory(ctx context.Context, account, id, operation, text string, rev *int64, check CrewMemoryCheck) (CrewMemory, error) {
	var m CrewMemory
	now := time.Now().UnixMilli()
	err := s.crewWrite(ctx, account, func(tx *sql.Tx) error {
		var err error
		m, err = scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if rev != nil && m.Rev != *rev || m.Status == "forgotten" {
			return ErrCrewConflict
		}
		if check != nil && (operation == "approve" || operation == "restore" || operation == "pin" || operation == "unpin") {
			if err := check(ctx, tx, account, m.Text, m.SourceQuote); err != nil {
				return err
			}
		}
		if operation == "edit" {
			if m.Status != "active" {
				return ErrCrewConflict
			}
			m, err = addCrewMemory(ctx, tx, account, CrewMemory{
				Text: text, Kind: m.Kind, Scope: m.Scope, ScopeID: m.ScopeID, Author: "owner", Stated: true, Supersedes: m.ID,
				CrewMemoryState: CrewMemoryState{Status: "active", Pinned: m.Pinned},
			}, check)
			return err
		}
		switch operation {
		case "approve":
			if m.Status != "proposed" && m.Status != "unsure" {
				return ErrCrewConflict
			}
			if err := checkCrewMemoryForgotten(ctx, tx, account, m); err != nil {
				return err
			}
			if m.Supersedes != "" {
				if err := supersedeCrewMemory(ctx, tx, account, m, now); err != nil {
					return err
				}
			}
			m.Status = "active"
		case "dismiss":
			if m.ForgetRequested {
				m.ForgetRequested = false
				break
			}
			if m.Status != "proposed" && m.Status != "unsure" {
				return ErrCrewConflict
			}
			m.Status, m.Pinned, m.ValidTo = "forgotten", false, now
		case "forget":
			m.ForgetRequested = false
			m.Status, m.Pinned, m.ValidTo = "forgotten", false, now
		case "pin", "unpin":
			if m.Status != "active" {
				return ErrCrewConflict
			}
			m.Pinned = operation == "pin"
		case "restore":
			if m.Status != "superseded" {
				return ErrCrewConflict
			}
			const family = `WITH RECURSIVE ancestors(id,supersedes) AS (
    SELECT id,supersedes FROM crew_memories WHERE account=? AND id=?
    UNION SELECT m.id,m.supersedes FROM crew_memories m JOIN ancestors a ON m.id=a.supersedes WHERE m.account=?
   ), family(id) AS (
    SELECT id FROM ancestors
    UNION SELECT m.id FROM crew_memories m JOIN family f ON m.supersedes=f.id WHERE m.account=?
   ) `
			const active = " WHERE account=? AND id IN (SELECT id FROM family) AND json_extract(state,'$.status')='active'"
			if !m.Stated {
				var stated bool
				if err := tx.QueryRowContext(ctx, family+"SELECT EXISTS(SELECT 1 FROM crew_memories"+active+" AND stated=1)", account, id, account, account, account).Scan(&stated); err != nil {
					return err
				}
				if stated {
					return ErrCrewConflict
				}
			}
			_, err := tx.ExecContext(ctx, family+`UPDATE crew_memories SET state=json_set(state,'$.status','superseded','$.valid_to',?,'$.rev',json_extract(state,'$.rev')+1,'$.forget_requested',json('false'))`+active,
				account, id, account, account, now, account)
			if err != nil {
				return err
			}
			m.Status, m.ValidTo, m.ForgetRequested = "active", 0, false
		default:
			return ErrCrewInvalid
		}
		if err := setCrewMemory(ctx, tx, account, m); err != nil {
			return err
		}
		m.Rev++
		return nil
	})
	return m, err
}
