package state

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/olegpustovit/agentpack/internal/paths"
)

// SQLiteValue keeps integers exact and distinguishes an empty blob from NULL.
type SQLiteValue struct {
	Type string          `json:"type"`
	Data json.RawMessage `json:"data"`
}

func sqliteValue(value any) (SQLiteValue, error) {
	var kind string
	switch typed := value.(type) {
	case nil:
		kind = "null"
	case int64:
		kind = "integer"
	case float64:
		kind = "real"
	case string:
		kind = "text"
	case []byte:
		kind = "blob"
		// The driver can represent an empty BLOB as a typed nil slice.
		if typed == nil {
			value = []byte{}
		}
	default:
		return SQLiteValue{}, errors.New("unsupported SQLite value type")
	}
	data, err := json.Marshal(value)
	return SQLiteValue{Type: kind, Data: data}, err
}

func (v SQLiteValue) value() (any, error) {
	var target any
	switch v.Type {
	case "null":
		if !bytes.Equal(bytes.TrimSpace(v.Data), []byte("null")) {
			return nil, errors.New("invalid SQLite NULL")
		}
		return nil, nil
	case "integer":
		target = new(int64)
	case "real":
		target = new(float64)
	case "text":
		target = new(string)
	case "blob":
		target = new([]byte)
	default:
		return nil, errors.New("invalid SQLite value type")
	}
	if bytes.Equal(bytes.TrimSpace(v.Data), []byte("null")) {
		return nil, errors.New("typed SQLite value must not be NULL")
	}
	if err := json.Unmarshal(v.Data, target); err != nil {
		return nil, fmt.Errorf("decode SQLite %s: %w", v.Type, err)
	}
	switch value := target.(type) {
	case *int64:
		return *value, nil
	case *float64:
		return *value, nil
	case *string:
		return *value, nil
	case *[]byte:
		return bytes.Clone(*value), nil
	}
	panic("unreachable SQLite type")
}

type Change struct {
	Table      string      `json:"table"`
	PK         []byte      `json:"pk"`
	Column     string      `json:"column"`
	Value      SQLiteValue `json:"value"`
	ColVersion int64       `json:"hlc"`
	DBVersion  int64       `json:"batch"`
	SiteID     []byte      `json:"origin"`
	OriginSeq  int64       `json:"origin_seq"`
	Node       string      `json:"node"`
	Owner      string      `json:"owner,omitempty"`
	OwnerHLC   int64       `json:"owner_hlc,omitempty"`
	Op         string      `json:"op"`
}

func (s *Store) SiteID(ctx context.Context) ([]byte, error) {
	if site := s.site.Load(); site != nil {
		return bytes.Clone(*site), nil
	}
	var site []byte
	if err := s.Reader.QueryRowContext(withDBOp(ctx, dbReadSite), "SELECT site FROM sync_meta WHERE id=1").Scan(&site); err != nil {
		return nil, err
	}
	s.site.Store(&site)
	return bytes.Clone(site), nil
}

const ingestionVersion = "coalesce((SELECT seq FROM sqlite_sequence WHERE name='sync_batches'),0)"

func (s *Store) DBVersion(ctx context.Context) (int64, error) {
	var version int64
	err := s.Reader.QueryRowContext(withDBOp(ctx, dbReadVersion), "SELECT "+ingestionVersion).Scan(&version)
	return version, err
}

var (
	ErrChangeVersionTooLarge = errors.New("replicated transaction exceeds the change page byte limit")
	ErrCursorAhead           = errors.New("sync cursor is ahead of the source database")
)

type ChangeVersionTooLargeError struct {
	Version int64
	Limit   int
}

func (e *ChangeVersionTooLargeError) Error() string {
	return fmt.Sprintf("%s: version %d, limit %d", ErrChangeVersionTooLarge, e.Version, e.Limit)
}
func (e *ChangeVersionTooLargeError) Unwrap() error { return ErrChangeVersionTooLarge }

type OriginPosition struct {
	Origin []byte `json:"origin"`
	Seq    int64  `json:"seq"`
}

func (r *Replicator) Positions(ctx context.Context) ([]OriginPosition, error) {
	rows, err := r.s.replicationReads.QueryContext(withDBOp(ctx, dbReadPositions), `SELECT p.origin,p.seq FROM peer_positions p
		ORDER BY (SELECT id FROM sync_batches WHERE origin=p.origin ORDER BY seq LIMIT 1),p.origin`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []OriginPosition
	for rows.Next() {
		var p OriginPosition
		if err := rows.Scan(&p.Origin, &p.Seq); err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

func originPosition(ctx context.Context, db interface {
	QueryRowContext(context.Context, string, ...any) *sql.Row
}, origin []byte) (int64, error) {
	var seq int64
	err := db.QueryRowContext(withDBOp(ctx, dbReadPosition), "SELECT coalesce((SELECT seq FROM peer_positions WHERE origin=?),0)", origin).Scan(&seq)
	return seq, err
}

func (r *Replicator) Position(ctx context.Context, origin []byte) (int64, error) {
	return originPosition(ctx, r.s.Reader, origin)
}

func (r *Replicator) LogPage(ctx context.Context, origin []byte, after int64, maxBytes int) (json.RawMessage, int64, error) {
	if len(origin) != 16 {
		return nil, after, errors.New("invalid log origin")
	}
	return r.page(ctx, origin, after, nil, maxBytes)
}

// ChangePage reads local ingestion order for offline diagnostics.
func (r *Replicator) ChangePage(ctx context.Context, after int64, exclude []byte, maxBytes int) (json.RawMessage, int64, error) {
	return r.page(ctx, nil, after, exclude, maxBytes)
}

func changesQuery(origin []byte, predicate string) string {
	version, filter := "b.id", ""
	if origin != nil {
		version, filter = "b.seq", "b.origin=? AND "
	}
	return `SELECT l."table",l.pk,l."column",l.value,l.hlc,` + version + `,b.origin,b.seq,l.node,l.owner,l.owner_hlc,l.op
		FROM sync_batches b CROSS JOIN sync_log l ON l.batch=b.id WHERE ` + filter + version + predicate +
		" ORDER BY " + version + ",l.id"
}

func scanChange(rows *sql.Rows) (Change, error) {
	var c Change
	var value any
	if err := rows.Scan(&c.Table, &c.PK, &c.Column, &value, &c.ColVersion, &c.DBVersion, &c.SiteID, &c.OriginSeq, &c.Node, &c.Owner, &c.OwnerHLC, &c.Op); err != nil {
		return c, err
	}
	var err error
	c.Value, err = sqliteValue(value)
	return c, err
}

func (r *Replicator) page(ctx context.Context, origin []byte, after int64, exclude []byte, maxBytes int) (json.RawMessage, int64, error) {
	if after < 0 || maxBytes < 2 || len(exclude) != 0 && len(exclude) != 16 {
		return nil, after, errors.New("invalid change page parameters")
	}
	tx, err := r.s.replicationReads.BeginTx(ctx, &sql.TxOptions{ReadOnly: true})
	if err != nil {
		return nil, after, err
	}
	defer tx.Rollback()
	var high int64
	var args []any
	op := dbReadIngestionPage
	if origin != nil {
		op = dbReadOriginPage
		high, err = originPosition(ctx, tx, origin)
		args = append(args, origin)
	} else {
		err = tx.QueryRowContext(withDBOp(ctx, dbReadVersion), "SELECT "+ingestionVersion).Scan(&high)
	}
	if err != nil {
		return nil, after, err
	}
	if after > high {
		return nil, after, ErrCursorAhead
	}
	rows, err := tx.QueryContext(withDBOp(ctx, op), changesQuery(origin, ">? AND (? IS NULL OR b.origin IS NOT ?)"), append(args, after, exclude, exclude)...)
	if err != nil {
		return nil, after, err
	}
	defer rows.Close()
	var page bytes.Buffer
	page.WriteByte('[')
	encoder := json.NewEncoder(&page)
	complete, next, version := 1, after, int64(-1)
	for rows.Next() {
		change, err := scanChange(rows)
		if err != nil {
			return nil, after, err
		}
		if change.DBVersion != version {
			if version >= 0 {
				complete, next = page.Len(), version
			}
			version = change.DBVersion
		}
		if page.Len() > 1 {
			page.WriteByte(',')
		}
		if err := encoder.Encode(change); err != nil {
			return nil, after, err
		}
		if page.Len()+1 > maxBytes {
			if complete == 1 {
				return nil, after, &ChangeVersionTooLargeError{Version: version, Limit: maxBytes}
			}
			page.Truncate(complete)
			high = next
			break
		}
	}
	if err := rows.Err(); err != nil {
		return nil, after, err
	}
	page.WriteByte(']')
	return page.Bytes(), high, nil
}

// WriteLogBatch freezes an oversized batch in a read snapshot.
func (r *Replicator) WriteLogBatch(ctx context.Context, origin []byte, version int64, out io.Writer) error {
	return r.writeBatch(ctx, origin, version, nil, out)
}
func (r *Replicator) WriteVersion(ctx context.Context, version int64, exclude []byte, out io.Writer) error {
	return r.writeBatch(ctx, nil, version, exclude, out)
}
func (r *Replicator) writeBatch(ctx context.Context, origin []byte, version int64, exclude []byte, out io.Writer) error {
	var args []any
	op := dbReadIngestionBatch
	if origin != nil {
		op = dbReadOriginBatch
		args = append(args, origin)
	}
	rows, err := r.s.replicationReads.QueryContext(withDBOp(ctx, op), changesQuery(origin, "=? AND (? IS NULL OR b.origin IS NOT ?)"), append(args, version, exclude, exclude)...)
	if err != nil {
		return err
	}
	defer rows.Close()
	if _, err := io.WriteString(out, "["); err != nil {
		return err
	}
	separator := ""
	encoder := json.NewEncoder(out)
	for rows.Next() {
		change, err := scanChange(rows)
		if err != nil {
			return err
		}
		if _, err := io.WriteString(out, separator); err != nil {
			return err
		}
		if err := encoder.Encode(change); err != nil {
			return err
		}
		separator = ","
	}
	if err := rows.Err(); err != nil {
		return err
	}
	_, err = io.WriteString(out, "]")
	return err
}

func (r *Replicator) Changes(ctx context.Context, after int64, exclude []byte, maxBytes int) ([]Change, int64, error) {
	page, next, err := r.ChangePage(ctx, after, exclude, maxBytes)
	if err != nil {
		return nil, next, err
	}
	var changes []Change
	return changes, next, json.Unmarshal(page, &changes)
}

// A watermark outside state.db lets a restored origin continue above its
// already-served sequence. Retained copies can still serve the missing batches.
func (s *Store) servedFile() string { return filepath.Join(s.home, "state.log.served") }
func (r *Replicator) NoteServed(version int64) error {
	s := r.s
	s.servedMu.Lock()
	defer s.servedMu.Unlock()
	if version <= s.served {
		return nil
	}
	if err := paths.WriteAtomic(s.servedFile(), []byte(strconv.FormatInt(version, 10)), 0600, paths.SyncFileAndParent); err != nil {
		return err
	}
	s.served = version
	return nil
}
func (s *Store) catchUpServed(ctx context.Context) error {
	data, err := os.ReadFile(s.servedFile())
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	s.served, err = strconv.ParseInt(strings.TrimSpace(string(data)), 10, 64)
	if err != nil || s.served < 0 {
		return errors.New("invalid served replication watermark")
	}
	site, err := s.SiteID(ctx)
	if err != nil {
		return err
	}
	position, err := s.replicator.Position(ctx, site)
	if err != nil || s.served <= position {
		return err
	}
	return Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		if err := setPosition(ctx, tx, site, s.served); err != nil {
			return err
		}
		// Ingestion positions are local and also monotonic across restores.
		_, err := tx.ExecContext(ctx, "UPDATE sqlite_sequence SET seq=max(seq,?) WHERE name='sync_batches'", s.served)
		return err
	})
}

func setPosition(ctx context.Context, tx *sql.Tx, origin []byte, seq int64) error {
	_, err := tx.ExecContext(withApplyOp(ctx, dbApplySetPosition), `INSERT INTO peer_positions(origin,seq) VALUES (?,?)
		ON CONFLICT(origin) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq`, origin, seq)
	return err
}

// Cursor is the source ingestion cursor used by local diagnostic readers.
func (r *Replicator) Cursor(ctx context.Context, site []byte) (int64, error) {
	var seq int64
	err := r.s.Reader.QueryRowContext(ctx, "SELECT coalesce((SELECT seq FROM sync_source_cursors WHERE site=?),0)", site).Scan(&seq)
	return seq, err
}

// RecoverPosition rewinds a cursor only as far as the retained batches.
func (r *Replicator) RecoverPosition(ctx context.Context, origin []byte) error {
	_, err := r.s.DB.ExecContext(ctx, `UPDATE peer_positions SET seq=coalesce(
		(SELECT max(seq) FROM sync_batches WHERE origin=?1),0) WHERE origin=?1`, origin)
	return err
}

func setCursor(ctx context.Context, tx *sql.Tx, site []byte, seq int64) error {
	if len(site) != 16 || seq < 0 {
		return errors.New("invalid source cursor")
	}
	_, err := tx.ExecContext(withApplyOp(ctx, dbApplySetCursor), `INSERT INTO sync_source_cursors(site,seq) VALUES (?,?)
		ON CONFLICT(site) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq`, site, seq)
	return err
}

// Acknowledge records a peer's applied cursor. The immutable log still carries
// collected deletes for a machine joining later.
func (r *Replicator) Acknowledge(ctx context.Context, peer string, origin []byte, seq int64) error {
	if seq <= 0 {
		return nil
	}
	var prior int64
	if err := r.s.Reader.QueryRowContext(ctx, "SELECT coalesce((SELECT seq FROM sync_peer_acks WHERE peer=? AND origin=?),0)", peer, origin).Scan(&prior); err != nil || seq <= prior {
		return err
	}
	return Transaction(ctx, r.s.DB, func(tx *sql.Tx) error {
		return r.s.collectTombstones(ctx, tx, &peer, origin, seq)
	})
}

// Retain compact deletion records for future peers and discard obsolete
// bodies after their delete reaches every enrolled peer.
// shortcut: retain ordinary field history until per-origin snapshots can replace it.
func (s *Store) collectTombstones(ctx context.Context, tx *sql.Tx, peer *string, origin []byte, seq int64) error {
	if driver, native := s.DB.Driver().(dbConnector); native && driver.lib.collectTombstones && driver.lib.nativeReplication(os.Getenv("AGENTPACK_IMPL_DB_APPLY")) {
		var ack any
		if peer != nil {
			ack = *peer
		}
		_, err := tx.ExecContext(withDBOp(ctx, dbCollectTombstones), "", ack, origin, seq)
		return err
	}
	if peer != nil {
		if _, err := tx.ExecContext(ctx, `INSERT INTO sync_peer_acks(peer,origin,seq) VALUES (?,?,?)
			ON CONFLICT(peer,origin) DO UPDATE SET seq=excluded.seq WHERE seq<excluded.seq`, *peer, origin, seq); err != nil {
			return err
		}
	}
	const passed = `f.origin=?1 AND f.deleted AND EXISTS(SELECT 1 FROM sync_batches b
	 WHERE b.id=f.version AND b.seq<=?2 AND NOT EXISTS(SELECT 1 FROM registry_peers p
	 LEFT JOIN sync_peer_acks a ON a.peer=p.node_id AND a.origin=b.origin
	 LEFT JOIN mesh_nodes m ON m.node_id=p.node_id AND m.site_id=b.origin
	 WHERE p.mesh=1 AND p.removed=0 AND m.node_id IS NULL AND coalesce(a.seq,0)<b.seq))`
	for _, entry := range []struct{ clock, table, extra string }{
		{"event_clock", "conversation_events", ""},
		{"field_clock", "archive_edits", ` AND f."table"='archive_edits' AND f."column"='-1'`},
	} {
		eligible := `SELECT f.pk,f.hlc,f.node FROM ` + entry.clock + ` f WHERE ` + passed + entry.extra
		if _, err := tx.ExecContext(ctx, `WITH eligible AS MATERIALIZED (`+eligible+`)
			DELETE FROM sync_log AS l WHERE l."table"=`+literal(entry.table)+`
			AND l.pk IN (SELECT pk FROM eligible) AND l.op IN ('seed','insert','update')
			AND EXISTS(SELECT 1 FROM eligible f WHERE l.pk=f.pk AND (l.hlc,l.node)<=(f.hlc,f.node))`, origin, seq); err != nil {
			return err
		}
	}
	if _, err := tx.ExecContext(ctx, "DELETE FROM event_clock AS f WHERE "+passed, origin, seq); err != nil {
		return err
	}
	_, err := tx.ExecContext(ctx, `DELETE FROM field_clock AS f WHERE f."column"='-1' AND `+passed, origin, seq)
	return err
}
