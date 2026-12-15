package state

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
)

type archiveClock struct {
	CL       int64  `json:"cl"`
	Version  int64  `json:"version"`
	Site     []byte `json:"site"`
	Node     string `json:"node,omitempty"`
	Hash     string `json:"hash"`
	PrunedBy []byte `json:"pruned_by"`
}

var ErrArchivePending = errors.New("newer archived history awaits the main gateway; retry after archive handover")

func archivedValueHash(body string) string {
	sum := sha256.Sum256([]byte(body))
	return hex.EncodeToString(sum[:])
}

// RememberArchiveClocks retains the copied body stamps before live pruning.
func RememberArchiveClocks(ctx context.Context, tx *sql.Tx, id string) error {
	rows, err := tx.QueryContext(ctx, `SELECT f.pk,f.hlc,f.node,f.origin,e.body,m.site
 FROM conversation_events e CROSS JOIN event_clock f
 ON f.pk=CAST(json_array(e.session_id,e.seq) AS BLOB) AND NOT f.deleted
 CROSS JOIN sync_meta m WHERE e.session_id=?`, id)
	if err != nil {
		return err
	}
	defer rows.Close()
	insert, err := tx.PrepareContext(ctx, `INSERT INTO archive_event_clocks(pk,clock) VALUES (?,?)
	ON CONFLICT(pk) DO UPDATE SET clock=json_set(clock,'$.pruned_by',json_extract(excluded.clock,'$.pruned_by'))
	WHERE json_extract(clock,'$.pruned_by') IS NOT json_extract(excluded.clock,'$.pruned_by')`)
	if err != nil {
		return err
	}
	defer insert.Close()
	for rows.Next() {
		var pk []byte
		var clock archiveClock
		var body string
		if err := rows.Scan(&pk, &clock.Version, &clock.Node, &clock.Site, &body, &clock.PrunedBy); err != nil {
			return err
		}
		clock.CL = 1
		clock.Hash = archivedValueHash(body)
		data, err := json.Marshal(clock)
		if err != nil {
			return err
		}
		if _, err := insert.ExecContext(ctx, pk, string(data)); err != nil {
			return err
		}
	}
	return rows.Err()
}

// PruneArchivedEvents distinguishes a verified archive copy from an owner's
// deletion of a coalesced event. Both operations travel in the origin log.
func (s *Store) PruneArchivedEvents(ctx context.Context, tx *sql.Tx, id string) error {
	if _, err := tx.ExecContext(ctx, "UPDATE sync_meta SET prune=1 WHERE id=1"); err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, "DELETE FROM conversation_events WHERE session_id=?", id); err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, "UPDATE sync_meta SET prune=0 WHERE id=1"); err != nil {
		return err
	}
	var enrolled bool
	var site []byte
	var seq int64
	if err := tx.QueryRowContext(ctx, `SELECT site,(SELECT seq FROM peer_positions WHERE origin=site),
	 EXISTS(SELECT 1 FROM registry_peers WHERE mesh=1 AND removed=0) FROM sync_meta WHERE id=1`).Scan(&site, &seq, &enrolled); err != nil {
		return err
	}
	if enrolled {
		return nil
	}
	return s.collectTombstones(ctx, tx, nil, site, seq)
}

func applyArchiveEdit(ctx context.Context, tx *sql.Tx, archive *sql.DB, edit archiveEdit, body string) error {
	id, seq, err := eventKey(edit.PK)
	if err != nil {
		return err
	}
	var archived bool
	if err := tx.QueryRowContext(ctx, "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND archived_at>0)", id).Scan(&archived); err != nil {
		return err
	}
	if !archived {
		return ErrArchivePending
	}
	// Legacy journal keys retain their original encoding for acknowledgement.
	pk := edit.PK
	if pk[0] == 2 {
		if err := tx.QueryRowContext(ctx, "SELECT CAST(json_array(?,?) AS BLOB)", id, seq).Scan(&pk); err != nil {
			return err
		}
	}
	var previous archiveClock
	var encoded string
	err = tx.QueryRowContext(ctx, "SELECT clock FROM archive_event_clocks WHERE pk=?", pk).Scan(&encoded)
	if err == nil {
		if err := json.Unmarshal([]byte(encoded), &previous); err != nil {
			return err
		}
		if previous.CL <= 0 || previous.Version < 0 || len(previous.Site) != 16 {
			return errors.New("invalid archived event clock")
		}
	} else if !errors.Is(err, sql.ErrNoRows) {
		return err
	}
	if edit.Deleted && bytes.Equal(edit.Site, previous.PrunedBy) {
		return nil
	}
	if !edit.Deleted {
		var entry struct {
			Seq int64 `json:"seq"`
		}
		if json.Unmarshal([]byte(body), &entry) != nil || entry.Seq != seq {
			return errors.New("invalid archived event body")
		}
	}
	copy, err := archive.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer copy.Rollback()
	var oldBody string
	err = copy.QueryRowContext(ctx, "SELECT body FROM conversation_events WHERE session_id=? AND seq=?", id, seq).Scan(&oldBody)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return err
	}
	var newer bool
	// Old pending journal records keep their pre-cutover order.
	if edit.Node == "" && previous.Node == "" {
		if err := tx.QueryRowContext(ctx, "SELECT (?,?,?,?)>(?,?,?,?)", edit.CL, edit.Version, body, edit.Site, previous.CL, previous.Version, oldBody, previous.Site).Scan(&newer); err != nil {
			return err
		}
	} else {
		newer = edit.Version > previous.Version || edit.Version == previous.Version && edit.Node > previous.Node
	}
	if !newer {
		return nil
	}
	if edit.Deleted {
		_, err = copy.ExecContext(ctx, "DELETE FROM conversation_events WHERE session_id=? AND seq=?", id, seq)
	} else {
		_, err = copy.ExecContext(ctx, `INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)
 ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body`, id, seq, body)
	}
	if err != nil {
		return err
	}
	incoming := archiveClock{CL: edit.CL, Version: edit.Version, Site: edit.Site, Node: edit.Node, Hash: archivedValueHash(body), PrunedBy: previous.PrunedBy}
	if len(incoming.PrunedBy) == 0 {
		if err := tx.QueryRowContext(ctx, "SELECT site FROM sync_meta WHERE id=1").Scan(&incoming.PrunedBy); err != nil {
			return err
		}
	}
	clock, err := json.Marshal(incoming)
	if err != nil {
		return err
	}
	if _, err := tx.ExecContext(ctx, `INSERT INTO archive_event_clocks(pk,clock) VALUES (?,?)
 ON CONFLICT(pk) DO UPDATE SET clock=excluded.clock`, pk, string(clock)); err != nil {
		return err
	}
	return copy.Commit()
}
