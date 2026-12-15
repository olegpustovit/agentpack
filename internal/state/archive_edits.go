package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
)

type archiveEdit struct {
	PK      []byte `json:"pk"`
	Session string `json:"session"`
	CL      int64  `json:"cl"`
	Version int64  `json:"version"`
	Site    []byte `json:"site"`
	Node    string `json:"node,omitempty"`
	Deleted bool   `json:"deleted"`
}

var errInvalidEventKey = errors.New("invalid archived event key")

const archiveClockReadSQL = "SELECT clock FROM archive_event_clocks WHERE pk=?"

func eventKey(pk []byte) (string, int64, error) {
	if len(pk) > 0 && pk[0] == 2 {
		return legacyEventKey(pk)
	}
	var key []json.RawMessage
	var session string
	var seq int64
	if json.Unmarshal(pk, &key) != nil || len(key) != 2 || json.Unmarshal(key[0], &session) != nil ||
		json.Unmarshal(key[1], &seq) != nil || session == "" || len(session) > 256 || seq <= 0 {
		return "", 0, errInvalidEventKey
	}
	return session, seq, nil
}

func (r *Replicator) preserveArchiveEdit(ctx context.Context, tx *sql.Tx, c receivedChange) (handled, changed bool, reject string, err error) {
	id, seq, err := eventKey(c.PK)
	if err != nil {
		return false, false, "invalid archive event key", nil
	}
	var encoded string
	err = tx.QueryRowContext(withApplyOp(ctx, dbReadArchiveClock), archiveClockReadSQL, c.PK).Scan(&encoded)
	if errors.Is(err, sql.ErrNoRows) {
		return false, false, "", nil
	}
	if err != nil {
		return false, false, "", err
	}
	var proof archiveClock
	if json.Unmarshal([]byte(encoded), &proof) != nil || proof.Version < 0 || len(proof.Site) != 16 {
		return false, false, "invalid archived event clock", nil
	}
	// A cutover seed has no event revision relative to an existing archive.
	// Migrated pending edits carry their legacy revision in the journal.
	if c.Op == "seed" {
		return true, false, "", nil
	}
	edit := archiveEdit{PK: c.PK, Session: id, CL: 1, Version: c.ColVersion, Site: c.SiteID, Node: c.Node, Deleted: c.Op == "delete"}
	body, _ := c.value.(string)
	if c.Op == "prune" {
		// The receiver may still have the owner's newer live body. Preserve it
		// before deleting the live copy, including on the next Main.
		// Scan may reuse the destination buffer, so keep the wire origin separate.
		edit.Site = nil
		err = tx.QueryRowContext(withApplyOp(ctx, dbReadPruneBody), `SELECT e.body,f.hlc,f.node,f.origin FROM conversation_events e
		JOIN event_clock f ON f.pk=? AND NOT f.deleted
		WHERE e.session_id=? AND e.seq=?`, c.PK, id, seq).Scan(&body, &edit.Version, &edit.Node, &edit.Site)
		if errors.Is(err, sql.ErrNoRows) {
			return false, false, "", nil
		}
		if err != nil {
			return false, false, "", err
		}
	}
	if edit.Version < proof.Version || edit.Version == proof.Version &&
		(edit.Node < proof.Node || edit.Node == proof.Node && archivedValueHash(body) == proof.Hash) {
		return c.Op != "prune", false, "", nil
	}
	if !edit.Deleted {
		var entry struct {
			Seq int64 `json:"seq"`
		}
		if json.Unmarshal([]byte(body), &entry) != nil || entry.Seq != seq {
			return false, false, "invalid archived event body", nil
		}
	} else {
		edit.CL = 2
	}
	metadata, err := json.Marshal(edit)
	if err != nil {
		return false, false, "", err
	}
	key := archivedValueHash(string(metadata) + "\x00" + body)
	inserted, err := r.recordArchiveEdit(ctx, tx, key, string(metadata), body)
	return c.Op != "prune", inserted, "", err
}

const archiveApplyModeSQL = "UPDATE sync_meta SET applying=? WHERE id=1"

const archiveEditInsertSQL = `INSERT OR IGNORE INTO archive_edits(id,edit,body)
 SELECT ?1,?2,?3 WHERE NOT EXISTS(SELECT 1 FROM field_clock WHERE "table"='archive_edits'
 AND pk=CAST(json_array(?1) AS BLOB) AND "column"='-1' AND deleted)
 AND NOT EXISTS(SELECT 1 FROM sync_log WHERE "table"='archive_edits' AND pk=CAST(json_array(?1) AS BLOB) AND op='delete')`

func (r *Replicator) recordArchiveEdit(ctx context.Context, tx *sql.Tx, key, metadata, body string) (bool, error) {
	// The journal entry is local work even when its cause is a replicated mutation.
	driver, native := r.s.DB.Driver().(dbConnector)
	if native && (driver.lib.typedArchiveJournal || driver.lib.archiveJournal) && ctx.Value(dbApplyKey{}) == true {
		op, query := dbStatementOp(dbApplyArchiveJournal), archiveEditInsertSQL
		if driver.lib.typedArchiveJournal {
			op, query = dbTypedArchiveJournal, ""
		}
		result, err := tx.ExecContext(withDBOp(ctx, op), query, key, metadata, body)
		if err != nil {
			return false, err
		}
		count, err := result.RowsAffected()
		return count > 0, err
	}
	if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 0); err != nil {
		return false, err
	}
	result, err := tx.ExecContext(ctx, archiveEditInsertSQL, key, metadata, body)
	if err != nil {
		return false, err
	}
	if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 1); err != nil {
		return false, err
	}
	count, err := result.RowsAffected()
	return count > 0, err
}

// DrainArchiveEdits acknowledges a relayed edit only after archive.db has durably committed it.
func (s *Store) DrainArchiveEdits(ctx context.Context) (result error) {
	local, err := s.NodeID(ctx)
	if err != nil {
		return err
	}
	roles, err := s.Main(ctx)
	if err != nil || roles.MainNode != local || roles.ArchiveNode != local {
		return err
	}
	rows, err := s.Reader.QueryContext(ctx, `SELECT a.id FROM archive_edits a
 JOIN sessions s ON s.id=json_extract(a.edit,'$.session') WHERE s.archived_at>0 ORDER BY a.id`)
	if err != nil {
		return err
	}
	var ids []string
	for rows.Next() {
		var id string
		if err := rows.Scan(&id); err != nil {
			rows.Close()
			return err
		}
		ids = append(ids, id)
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil || len(ids) == 0 {
		return err
	}
	if _, err := os.Lstat(filepath.Join(s.home, "archive.db")); err != nil {
		return err
	}
	archive, err := OpenArchive(s.home)
	if err != nil {
		return err
	}
	defer func() { result = errors.Join(result, archive.Close()) }()
	for _, id := range ids {
		if err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
			var ready bool
			if err := tx.QueryRowContext(ctx, "SELECT "+LocalArchiveSQL).Scan(&ready); err != nil {
				return err
			}
			if !ready {
				return ErrArchivePending
			}
			var encoded, body string
			if err := tx.QueryRowContext(ctx, "SELECT edit,body FROM archive_edits WHERE id=?", id).Scan(&encoded, &body); errors.Is(err, sql.ErrNoRows) {
				return nil
			} else if err != nil {
				return err
			}
			var edit archiveEdit
			if err := json.Unmarshal([]byte(encoded), &edit); err != nil {
				return err
			}
			if id != archivedValueHash(encoded+"\x00"+body) || edit.CL <= 0 || edit.Version < 0 || len(edit.Site) != 16 {
				return errors.New("invalid archived edit")
			}
			session, _, err := eventKey(edit.PK)
			if err != nil {
				return err
			}
			if session != edit.Session || edit.Deleted != (edit.CL%2 == 0) {
				return errors.New("invalid archived edit key or lifetime")
			}
			if err := applyArchiveEdit(ctx, tx, archive, edit, body); err != nil {
				return err
			}
			_, err = tx.ExecContext(ctx, "DELETE FROM archive_edits WHERE id=?", id)
			return err
		}); err != nil {
			return err
		}
	}
	return nil
}
