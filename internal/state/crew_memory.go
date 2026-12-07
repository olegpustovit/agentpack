package state

import (
	"context"
	"crypto/rand"
	"database/sql"
	"slices"
	"strings"
	"time"
	"unicode/utf8"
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

func ensureCrewMemoryIndex(ctx context.Context, db *sql.DB) error {
	const exists = "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='crew_memory_fts' AND type='table')"
	var ok bool
	if err := db.QueryRowContext(ctx, exists).Scan(&ok); err != nil || ok {
		return err
	}
	return Transaction(ctx, db, func(tx *sql.Tx) error {
		if err := tx.QueryRowContext(ctx, exists).Scan(&ok); err != nil || ok {
			return err
		}
		_, err := tx.ExecContext(ctx, crewMemoryIndexDDL)
		return err
	})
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
	CrewMemoryState
}

type CrewMemoryState struct {
	Status  string `json:"status"`
	Pinned  bool   `json:"pinned"`
	ValidTo int64  `json:"valid_to"`
	Rev     int64  `json:"rev"`
}

type CrewMemoryScope struct {
	Scope string
	ID    string
}

const crewMemoryColumns = "id,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at,state"
const crewMemories = "SELECT " + crewMemoryColumns + " FROM crew_memories WHERE account=?" + crewAccount

func scanCrewMemory(row crewScanner) (CrewMemory, error) {
	var m CrewMemory
	err := scanCrewJSON(row, &m.CrewMemoryState, &m.ID, &m.Scope, &m.ScopeID, &m.Kind, &m.Text, &m.Stated, &m.Supersedes, &m.Author, &m.SourceThread, &m.SourceSeq, &m.SourceQuote, &m.ValidFrom, &m.RecordedAt)
	return m, err
}

func (s *Store) CrewMemories(ctx context.Context, account string, scope CrewMemoryScope, status string) ([]CrewMemory, error) {
	return crewList(ctx, s.Reader, scanCrewMemory, crewMemories+" AND (?='' OR (scope=? AND scope_id=?)) AND (?='' OR json_extract(state,'$.status')=?) ORDER BY recorded_at DESC,id", account, scope.Scope, scope.Scope, scope.ID, status, status)
}

// SearchCrewMemories searches only the scopes the caller authorizes for this
// turn. The canonical row must still be active even if the local index is stale.
func (s *Store) SearchCrewMemories(ctx context.Context, account, query string, scopes []CrewMemoryScope, limit int) ([]CrewMemory, error) {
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
	scopeFilters := make([]string, 0, len(scopes))
	args := []any{strings.Join(words, " AND "), account}
	for _, scope := range scopes {
		scopeFilters = append(scopeFilters, "(scope=? AND scope_id=?)")
		args = append(args, scope.Scope, scope.ID)
	}
	args = append(args, min(max(limit, 1), 100))
	return crewList(ctx, s.Reader, scanCrewMemory, "SELECT "+crewMemoryColumns+" FROM crew_memories"+
		" JOIN (SELECT rowid AS memory_rowid,rank FROM crew_memory_fts WHERE crew_memory_fts MATCH ?) AS hits ON crew_memories.rowid=hits.memory_rowid"+
		" WHERE account=?"+crewAccount+" AND json_extract(state,'$.status')='active' AND ("+strings.Join(scopeFilters, " OR ")+") ORDER BY hits.rank,id LIMIT ?", args...)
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
	prev.Status, prev.ValidTo = "superseded", at
	return setCrewMemory(ctx, tx, account, prev)
}

func (s *Store) AddCrewMemory(ctx context.Context, account string, m CrewMemory) (CrewMemory, error) {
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
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		switch m.Scope {
		case "owner":
			if m.ScopeID != "" {
				return ErrCrewInvalid
			}
		case "agent":
			if _, err := scanCrewAgent(tx.QueryRowContext(ctx, crewAgents+" AND id=?", account, m.ScopeID)); err != nil {
				return err
			}
		case "thread":
			if _, err := scanCrewThread(tx.QueryRowContext(ctx, crewThreads+" AND id=?", account, m.ScopeID)); err != nil {
				return err
			}
		case "project":
			if m.ScopeID == "" {
				return ErrCrewInvalid
			}
		}
		if m.SourceThread != "" || m.SourceSeq != 0 || m.SourceQuote != "" {
			if _, err := scanCrewItem(tx.QueryRowContext(ctx, crewItems+" AND seq=?", account, m.SourceThread, m.SourceSeq)); err != nil {
				return err
			}
		}
		if m.Supersedes != "" {
			if m.Status == "active" {
				if err := supersedeCrewMemory(ctx, tx, account, m, now); err != nil {
					return err
				}
			} else {
				prev, err := scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", account, m.Supersedes))
				if err != nil {
					return err
				}
				if prev.Scope != m.Scope || prev.ScopeID != m.ScopeID {
					return ErrCrewConflict
				}
			}
		}
		return crewJSON(ctx, tx, m.CrewMemoryState, "INSERT INTO crew_memories(state,id,account,scope,scope_id,kind,text,stated,supersedes,author,source_thread,source_seq,source_quote,valid_from,recorded_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", m.ID, account, m.Scope, m.ScopeID, m.Kind, m.Text, m.Stated, m.Supersedes, m.Author, m.SourceThread, m.SourceSeq, m.SourceQuote, m.ValidFrom, m.RecordedAt)
	})
	return m, err
}

// ChangeCrewMemory never revives a forgotten sentence. Restoring a superseded
// version closes the active sentence elsewhere in that version family.
func (s *Store) ChangeCrewMemory(ctx context.Context, account, id, operation string, rev int64) (CrewMemory, error) {
	var m CrewMemory
	now := time.Now().UnixMilli()
	err := s.crewWrite(ctx, account, func(tx *sql.Tx, _ CrewAuthority) error {
		var err error
		m, err = scanCrewMemory(tx.QueryRowContext(ctx, crewMemories+" AND id=?", account, id))
		if err != nil {
			return err
		}
		if m.Rev != rev || m.Status == "forgotten" {
			return ErrCrewConflict
		}
		switch operation {
		case "approve":
			if m.Status != "proposed" && m.Status != "unsure" {
				return ErrCrewConflict
			}
			if m.Supersedes != "" {
				if err := supersedeCrewMemory(ctx, tx, account, m, now); err != nil {
					return err
				}
			}
			m.Status = "active"
		case "dismiss":
			if m.Status != "proposed" {
				return ErrCrewConflict
			}
			m.Status, m.Pinned, m.ValidTo = "forgotten", false, now
		case "forget":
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
			_, err := tx.ExecContext(ctx, `WITH RECURSIVE ancestors(id,supersedes) AS (
    SELECT id,supersedes FROM crew_memories WHERE account=? AND id=?
    UNION SELECT m.id,m.supersedes FROM crew_memories m JOIN ancestors a ON m.id=a.supersedes WHERE m.account=?
   ), family(id) AS (
    SELECT id FROM ancestors
    UNION SELECT m.id FROM crew_memories m JOIN family f ON m.supersedes=f.id WHERE m.account=?
   ) UPDATE crew_memories SET state=json_set(state,'$.status','superseded','$.valid_to',?,'$.rev',json_extract(state,'$.rev')+1)
    WHERE account=? AND id IN (SELECT id FROM family) AND json_extract(state,'$.status')='active'`, account, id, account, account, now, account)
			if err != nil {
				return err
			}
			m.Status, m.ValidTo = "active", 0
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
