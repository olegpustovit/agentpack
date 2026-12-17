package state

import (
	"bytes"
	"cmp"
	"context"
	"database/sql"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"slices"
	"strings"

	"github.com/ncruces/go-sqlite3"
)

type RejectedChange struct {
	Version int64
	Reason  string
}

type receivedChange struct {
	Change
	value       any
	keys        []any
	order       int
	pruneProven bool
}

func (r *Replicator) prepare(change Change) (receivedChange, string, error) {
	f, known := r.s.fields[change.Table]
	if !known || change.Column != "-1" && change.Column != "-row" && !slices.Contains(f.columns, change.Column) {
		return receivedChange{}, "unknown replicated table or column", nil
	}
	keys, err := f.keyValues(change.PK)
	if err != nil || change.ColVersion < 1 || change.ColVersion > math.MaxInt64-65536 || len(change.SiteID) != 16 || change.OriginSeq < 1 || change.Node == "" || len(change.Node) > 256 || change.OwnerHLC < 0 || change.OwnerHLC > change.ColVersion {
		return receivedChange{}, "invalid replicated change", nil
	}
	switch change.Op {
	case "seed":
		if change.ColVersion != 1 {
			return receivedChange{}, "invalid starting stamp", nil
		}
	case "seed_delete":
		if change.ColVersion != 2 || change.Column != "-1" {
			return receivedChange{}, "invalid legacy deletion stamp", nil
		}
	case "insert", "update":
		if change.Column == "-1" || change.Column == "-row" && change.Op != "insert" {
			return receivedChange{}, "invalid row marker", nil
		}
	case "delete", "prune":
		if change.Column != "-1" || change.Op == "prune" && change.Table != "conversation_events" {
			return receivedChange{}, "invalid replicated delete", nil
		}
	default:
		return receivedChange{}, "unknown replicated operation", nil
	}
	value, err := change.Value.value()
	if err != nil || (change.Column == "-1" || change.Column == "-row") && value != nil {
		return receivedChange{}, "invalid replicated value", nil
	}
	if strings.HasPrefix(change.Node, "site:") && change.Node != "site:"+hex.EncodeToString(change.SiteID) {
		return receivedChange{}, "offline author does not match origin", nil
	}
	if f.kind(change.Column) == owned && change.Op != "seed" && change.Op != "seed_delete" && change.Op != "prune" && change.Owner != change.Node {
		return receivedChange{}, "owned field was written by a non-owner", nil
	}
	reason, err := r.validate(change)
	return receivedChange{Change: change, value: value, keys: keys}, reason, err
}

func (r *Replicator) ApplyLog(ctx context.Context, changes []Change, origin []byte, next int64) ([]RejectedChange, error) {
	return r.applyPage(ctx, changes, origin, next, true)
}

func (r *Replicator) ApplyPage(ctx context.Context, changes []Change, site []byte, next int64) ([]RejectedChange, error) {
	return r.applyPage(ctx, changes, site, next, false)
}

func (r *Replicator) Apply(ctx context.Context, changes []Change) error {
	_, err := r.applyPage(ctx, changes, nil, 0, false)
	return err
}

type preparedPage struct {
	changes       []receivedChange
	source, local []byte
	next          int64
	originPage    bool
}

type appliedPage struct {
	rejected []RejectedChange
	visible  []Change
}

func (r *Replicator) applyPage(ctx context.Context, changes []Change, source []byte, next int64, originPage bool) ([]RejectedChange, error) {
	if (source != nil && len(source) != 16) || next < 0 {
		return nil, errors.New("invalid peer cursor")
	}
	var rejected []RejectedChange
	var valid []receivedChange
	for i, change := range changes {
		if i > 0 && change.DBVersion < changes[i-1].DBVersion {
			return nil, errors.New("unordered log batches")
		}
		if originPage && (!bytes.Equal(change.SiteID, source) || change.OriginSeq != change.DBVersion) {
			return nil, errors.New("unexpected origin in log batch")
		}
		c, reason, err := r.prepare(change)
		if err != nil {
			return nil, err
		}
		if source != nil && change.DBVersion > next {
			reason = "change version exceeds page cursor"
		}
		if reason != "" {
			rejected = append(rejected, RejectedChange{change.DBVersion, reason})
			continue
		}
		c.order = i
		valid = append(valid, c)
	}

	s := r.s
	driver, native := s.DB.Driver().(dbConnector)
	nativeApply := native && driver.lib.nativeReplication(os.Getenv("AGENTPACK_IMPL_DB_APPLY"))
	if len(changes) == 0 && originPage {
		probe := ctx
		if nativeApply {
			probe = withDBOp(ctx, dbReadEmptyOriginPage)
		}
		var missing bool
		err := s.Reader.QueryRowContext(probe, `SELECT coalesce((SELECT seq FROM peer_positions WHERE origin=?),0)<?
		 OR EXISTS(SELECT 1 FROM sync_deferred)`, source, next).Scan(&missing)
		if err != nil || !missing {
			return nil, err
		}
	}
	local, err := s.SiteID(ctx)
	if err != nil {
		return nil, err
	}
	page := preparedPage{changes: valid, source: source, local: local, next: next, originPage: originPage}
	result := appliedPage{rejected: rejected}
	if nativeApply {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
		if driver.lib.pageTransaction {
			ctx = context.WithValue(ctx, dbPageTransactionKey{}, true)
		}
	}
	if err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		return r.applyPreparedPage(ctx, tx, page, &result)
	}); err != nil {
		return nil, err
	}
	r.signal(result.visible)
	return result.rejected, nil
}

type dbApplyKey struct{}
type dbPageTransactionKey struct{}

func withApplyOp(ctx context.Context, op dbStatementOp) context.Context {
	if ctx.Value(dbApplyKey{}) == true {
		return withDBOp(ctx, op)
	}
	return ctx
}

// applyPreparedPage owns the database effects of applying a page. Validation
// hooks run before the transaction, and observers are notified after commit.
func (r *Replicator) applyPreparedPage(ctx context.Context, tx *sql.Tx, page preparedPage, result *appliedPage) error {
	if ctx.Value(dbPageTransactionKey{}) != true {
		if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyMode), "UPDATE sync_meta SET applying=? WHERE id=1", 1); err != nil {
			return err
		}
	}
	blocked, err := r.replayDeferred(ctx, tx, &result.visible)
	if err != nil {
		return err
	}
	valid := page.changes
	for len(valid) > 0 {
		first := valid[0]
		end := 1
		for end < len(valid) && valid[end].DBVersion == first.DBVersion {
			end++
		}
		batch := valid[:end]
		valid = valid[end:]
		if bytes.Equal(first.SiteID, page.local) {
			continue
		}
		for _, c := range batch {
			if !bytes.Equal(c.SiteID, first.SiteID) || c.OriginSeq != first.OriginSeq {
				return errors.New("mixed origins in a log batch")
			}
		}
		var id int64
		err := tx.QueryRowContext(withApplyOp(ctx, dbApplyReserveBatch), `INSERT INTO sync_batches(origin,seq) SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM sync_batches WHERE origin=?1 AND seq=?2) RETURNING id`, first.SiteID, first.OriginSeq).Scan(&id)
		if errors.Is(err, sql.ErrNoRows) {
			continue
		}
		if err != nil {
			return err
		}
		sessions := batchSessions(batch)
		hold := slices.ContainsFunc(sessions, func(id string) bool { return blocked[string(first.SiteID)+"\x00"+id] })
		var visible, relay []receivedChange
		if !hold {
			visible, relay, err = r.applyBatch(ctx, tx, id, batch, &result.rejected)
			hold = errors.Is(err, ErrArchivePending) || errors.Is(err, errOwnerPending)
			if err != nil && !hold {
				return err
			}
		}
		if hold {
			if page.source == nil {
				return ErrArchivePending
			}
			for _, session := range sessions {
				blocked[string(first.SiteID)+"\x00"+session] = true
			}
			relay = batch
		}
		if err := r.persistBatch(ctx, tx, id, first.SiteID, first.OriginSeq, relay, hold, sessions); err != nil {
			return err
		}
		for _, c := range visible {
			result.visible = append(result.visible, c.Change)
		}
	}

	// A move received from another origin can unblock a batch immediately.
	if len(blocked) > 0 {
		if _, err := r.replayDeferred(ctx, tx, &result.visible); err != nil {
			return err
		}
	}
	return r.finishPage(ctx, tx, page, result.rejected)
}

func (r *Replicator) finishPage(ctx context.Context, tx *sql.Tx, page preparedPage, rejected []RejectedChange) error {
	origin := page.originPage && !bytes.Equal(page.source, page.local)
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.pageFinish && ctx.Value(dbApplyKey{}) == true {
		args := make([]any, 0, 3+2*len(rejected))
		args = append(args, origin, page.source, page.next)
		for _, c := range rejected {
			args = append(args, c.Version, c.Reason)
		}
		_, err := tx.ExecContext(withDBOp(ctx, dbApplyFinishPage), "", args...)
		return err
	}
	for _, c := range rejected {
		if err := quarantine(ctx, tx, page.source, c); err != nil {
			return err
		}
	}
	if origin {
		if err := setPosition(ctx, tx, page.source, page.next); err != nil {
			return err
		}
	} else if page.source != nil {
		if err := setCursor(ctx, tx, page.source, page.next); err != nil {
			return err
		}
	}
	_, err := tx.ExecContext(withApplyOp(ctx, dbApplyMode), "UPDATE sync_meta SET applying=? WHERE id=1", 0)
	return err
}

func quarantine(ctx context.Context, tx *sql.Tx, source []byte, c RejectedChange) error {
	if source == nil {
		return nil
	}
	_, err := tx.ExecContext(withApplyOp(ctx, dbApplyQuarantine), "INSERT OR IGNORE INTO sync_quarantine(peer,version,reason) VALUES (?,?,?)", source, c.Version, c.Reason)
	return err
}

func appendLog(ctx context.Context, tx *sql.Tx, id int64, changes []receivedChange) error {
	if len(changes) == 0 {
		return nil
	}
	insert, err := tx.PrepareContext(withApplyOp(ctx, dbApplyAppendLog), `INSERT INTO sync_log(batch,"table",pk,"column",value,hlc,node,owner,owner_hlc,op)
	VALUES (?,?,?,?,?,?,?,?,?,?)`)
	if err != nil {
		return err
	}
	defer insert.Close()
	var args [10]any
	args[0] = id
	for _, c := range changes {
		if _, err := insert.ExecContext(ctx, appendLogFields(args[:1], c)...); err != nil {
			return err
		}
	}
	return nil
}

func appendLogFields(args []any, c receivedChange) []any {
	return append(args, c.Table, c.PK, c.Column, c.value, c.ColVersion, c.Node, c.Owner, c.OwnerHLC, c.Op)
}

func batchSessions(batch []receivedChange) []string {
	var ids []string
	for _, c := range batch {
		var id string
		switch c.Table {
		case "sessions", "conversation_events", "archive_blobs":
			id, _ = c.keys[0].(string)
		case "archive_event_clocks":
			if key, ok := c.keys[0].([]byte); ok {
				id, _, _ = eventKey(key)
			}
		}
		if id != "" && !slices.Contains(ids, id) {
			ids = append(ids, id)
		}
	}
	return ids
}

func (r *Replicator) persistBatch(ctx context.Context, tx *sql.Tx, id int64, origin []byte, seq int64, relay []receivedChange, deferred bool, sessions []string) error {
	var keys, body []byte
	if deferred {
		if len(sessions) == 0 {
			return errors.New("cannot defer log batch without a session")
		}
		changes := make([]Change, len(relay))
		for i, c := range relay {
			changes[i] = c.Change
		}
		var err error
		body, err = json.Marshal(changes)
		if err != nil {
			return err
		}
		keys, err = json.Marshal(sessions)
		if err != nil {
			return err
		}
	}
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.batchPersist && ctx.Value(dbApplyKey{}) == true {
		args := make([]any, 0, 5+9*len(relay))
		args = append(args, id, origin, seq, nil, nil)
		if deferred {
			args[3], args[4] = string(keys), string(body)
		}
		for _, c := range relay {
			args = appendLogFields(args, c)
		}
		_, err := tx.ExecContext(withDBOp(ctx, dbApplyPersistBatch), "", args...)
		return err
	}
	if deferred {
		if _, err := tx.ExecContext(withApplyOp(ctx, dbApplySaveDeferred), "INSERT INTO sync_deferred(peer,version,sessions,changes) VALUES (?,?,?,?)", origin, seq, string(keys), string(body)); err != nil {
			return err
		}
	}
	if err := appendLog(ctx, tx, id, relay); err != nil {
		return err
	}
	return setPosition(ctx, tx, origin, seq)
}

func (r *Replicator) replayDeferred(ctx context.Context, tx *sql.Tx, applied *[]Change) (map[string]bool, error) {
	rows, err := tx.QueryContext(withApplyOp(ctx, dbReadDeferredReplay), `SELECT d.id,d.peer,d.version,d.sessions,d.changes,b.id
	FROM sync_deferred d JOIN sync_batches b ON b.origin=d.peer AND b.seq=d.version ORDER BY d.id`)
	if err != nil {
		return nil, err
	}
	type pending struct {
		id, seq, batch    int64
		origin            []byte
		sessions, changes string
	}
	var queue []pending
	for rows.Next() {
		var p pending
		if err := rows.Scan(&p.id, &p.origin, &p.seq, &p.sessions, &p.changes, &p.batch); err != nil {
			rows.Close()
			return nil, err
		}
		queue = append(queue, p)
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return nil, err
	}
	// A deferred owner change may be followed by the handoff dependency from
	// another origin. Freeze only earlier entries from the same origin.
	byOrigin := map[string]map[string]bool{}
	blocked := map[string]bool{}
	for _, p := range queue {
		var ids []string
		if err := json.Unmarshal([]byte(p.sessions), &ids); err != nil {
			return nil, err
		}
		origin := string(p.origin)
		holds := byOrigin[origin]
		if holds == nil {
			holds = map[string]bool{}
			byOrigin[origin] = holds
		}
		hold := slices.ContainsFunc(ids, func(id string) bool { return holds[id] })
		if !hold {
			var changes []Change
			if err := json.Unmarshal([]byte(p.changes), &changes); err != nil {
				return nil, err
			}
			var batch []receivedChange
			var rejected []RejectedChange
			for _, c := range changes {
				value, err := c.Value.value()
				if err != nil {
					return nil, err
				}
				keys, err := r.s.fields[c.Table].keyValues(c.PK)
				if err != nil {
					return nil, err
				}
				batch = append(batch, receivedChange{Change: c, value: value, keys: keys, order: len(batch)})
			}
			visible, relay, err := r.applyBatch(ctx, tx, p.batch, batch, &rejected)
			hold = errors.Is(err, ErrArchivePending) || errors.Is(err, errOwnerPending)
			if err != nil && !hold {
				return nil, err
			}
			if !hold {
				if len(rejected) > 0 {
					if err := r.reconcileReplay(ctx, tx, p.batch, p.origin, p.seq, relay, rejected); err != nil {
						return nil, err
					}
				}
				if err := r.completeReplay(ctx, tx, p.id, visible); err != nil {
					return nil, err
				}
				for _, c := range visible {
					*applied = append(*applied, c.Change)
				}
			}
		}
		if hold {
			for _, id := range ids {
				holds[id] = true
				blocked[origin+"\x00"+id] = true
			}
		}
	}
	return blocked, nil
}

func (r *Replicator) reconcileReplay(ctx context.Context, tx *sql.Tx, batch int64, origin []byte, seq int64, relay []receivedChange, rejected []RejectedChange) error {
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.deferredReplay && ctx.Value(dbApplyKey{}) == true {
		args := make([]any, 0, 4+len(rejected)+9*len(relay))
		args = append(args, batch, origin, seq, int64(len(rejected)))
		for _, c := range rejected {
			args = append(args, c.Reason)
		}
		for _, c := range relay {
			args = appendLogFields(args, c)
		}
		_, err := tx.ExecContext(withDBOp(ctx, dbReconcileReplay), "", args...)
		return err
	}
	if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyDeleteLog), "DELETE FROM sync_log WHERE batch=?", batch); err != nil {
		return err
	}
	if err := appendLog(ctx, tx, batch, relay); err != nil {
		return err
	}
	for _, c := range rejected {
		c.Version = seq
		if err := quarantine(ctx, tx, origin, c); err != nil {
			return err
		}
	}
	return nil
}

// A savepoint lets a guarded batch remain in the durable relay log without
// exposing a partially applied transaction.
func (r *Replicator) applyBatch(ctx context.Context, tx *sql.Tx, id int64, batch []receivedChange, rejected *[]RejectedChange) (visible, relay []receivedChange, result error) {
	driver, native := r.s.DB.Driver().(dbConnector)
	nativeBatch := native && driver.lib.batchTransaction && ctx.Value(dbPageTransactionKey{}) == true
	begin, batchCtx := "SAVEPOINT apply_batch", ctx
	if nativeBatch {
		begin, batchCtx = "BEGIN", withDBOp(ctx, dbApplyBatchTx)
	}
	if _, err := tx.ExecContext(batchCtx, begin); err != nil {
		return nil, nil, err
	}
	var high int64
	defer func() {
		var cleanup error
		if nativeBatch {
			if result == nil {
				_, cleanup = tx.ExecContext(batchCtx, "RELEASE", high)
			} else {
				_, cleanup = tx.ExecContext(batchCtx, "ROLLBACK")
			}
		} else {
			if result != nil {
				_, cleanup = tx.ExecContext(ctx, "ROLLBACK TO apply_batch")
			}
			_, err := tx.ExecContext(ctx, "RELEASE apply_batch")
			cleanup = errors.Join(cleanup, err)
		}
		// Only a successful rollback may turn a failed batch into a deferred one.
		if cleanup != nil && (errors.Is(result, ErrArchivePending) || errors.Is(result, errOwnerPending)) {
			result = fmt.Errorf("rollback deferred replication batch: %w", cleanup)
			return
		}
		result = errors.Join(result, cleanup)
	}()
	var rejects []RejectedChange
	// An older Main can relay its verified prune after another Main rewrote
	// the same proof. Keep the proof from this batch for authorization.
	proofs := map[string]bool{}
	for _, c := range batch {
		if c.Table == "archive_event_clocks" && c.Column == "clock" {
			var clock archiveClock
			value, _ := c.value.(string)
			if json.Unmarshal([]byte(value), &clock) == nil && bytes.Equal(c.SiteID, clock.PrunedBy) {
				if pk, ok := c.keys[0].([]byte); ok {
					proofs[string(pk)] = true
				}
			}
		}
	}
	// Archive clocks are recorded before the prune or marker can consume data.
	ordered := make([]receivedChange, 0, len(batch))
	for _, c := range batch {
		if c.Table == "archive_event_clocks" || c.Table == "sessions" && c.Column == "archived_seq" {
			ordered = append(ordered, c)
		}
	}
	for _, c := range batch {
		if c.Table != "archive_event_clocks" && !(c.Table == "sessions" && c.Column == "archived_seq") {
			ordered = append(ordered, c)
		}
	}
	for _, c := range ordered {
		c.pruneProven = proofs[string(c.PK)]
		if c.Table == "sessions" && c.Column == "archived_at" {
			if n, ok := c.value.(int64); ok && n > 0 {
				var active bool
				err := tx.QueryRowContext(withApplyOp(ctx, dbReadArchiveGuard), `SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND node_id=`+LocalNodeSQL+` AND ended_at=0 AND conversation_state IN ('working','needs_you'))`, c.keys[0]).Scan(&active)
				if err != nil {
					return nil, nil, err
				}
				if active {
					return nil, nil, ErrArchivePending
				}
			}
		}
		changed, reason, err := r.applyField(ctx, tx, id, c)
		if err != nil {
			if c.Table == "conversation_events" && errors.Is(err, sqlite3.CONSTRAINT) {
				reason = rejectedFieldValue
			} else {
				return nil, nil, err
			}
		}
		if reason != "" {
			rejects = append(rejects, RejectedChange{c.DBVersion, reason})
			continue
		}
		high = max(high, c.ColVersion)
		if changed {
			visible = append(visible, c)
		}
		relay = append(relay, c)
	}
	// Relay in the source order; archive prioritization is only a local apply detail.
	slices.SortFunc(relay, func(a, b receivedChange) int { return a.order - b.order })

	if high > 0 && !nativeBatch {
		if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyMergeHLC), "UPDATE sync_meta SET hlc=max(hlc,?) WHERE id=1", high); err != nil {
			return nil, nil, err
		}
	}
	*rejected = append(*rejected, rejects...)
	return visible, relay, nil
}

const rejectedFieldValue = "replicated value violates a table constraint"

var errFieldConstraint = errors.New(rejectedFieldValue)

func fieldRowError(err error) error {
	if errors.Is(err, sqlite3.CONSTRAINT) {
		return errFieldConstraint
	}
	return err
}

var errOwnerPending = errors.New("session handoff has not arrived")

func (r *Replicator) authorize(ctx context.Context, tx *sql.Tx, f tableFields, c receivedChange) (bool, string, error) {
	if (c.Op == "seed" || c.Op == "seed_delete") || f.kind(c.Column) != owned {
		return true, "", nil
	}
	if c.Op == "prune" {
		if c.pruneProven {
			return true, "", nil
		}
		var proof string
		err := tx.QueryRowContext(withApplyOp(ctx, dbReadArchiveClock), archiveClockReadSQL, c.PK).Scan(&proof)
		var clock archiveClock
		if errors.Is(err, sql.ErrNoRows) {
			return false, "archive prune is missing its proof", nil
		}
		if err != nil {
			return false, "", err
		}
		if json.Unmarshal([]byte(proof), &clock) != nil || !bytes.Equal(c.SiteID, clock.PrunedBy) {
			return false, "archive prune has a different author from its proof", nil
		}
		return true, "", nil
	}
	if c.Table == "crew_threads" {
		return r.authorizeCrewThreadOwner(ctx, tx, c)
	}
	if c.Table != "sessions" && c.Table != "conversation_events" {
		i := slices.Index(f.keys, f.owner)
		if i < 0 || c.keys[i] != c.Node {
			return false, "owned field primary key names another node", nil
		}
		return true, "", nil
	}
	if c.Table == "sessions" && c.Op == "insert" && c.Column == "node_id" && c.value != c.Owner {
		return false, "session creator is not its owner", nil
	}
	decision, err := r.resolveStoredSessionOwner(ctx, tx, c)
	if err != nil {
		return false, "", err
	}
	switch decision {
	case sessionOwnerAllowed:
		return true, "", nil
	case sessionOwnerPending:
		return false, "", errOwnerPending
	default:
		return false, "owned field conflicts with the session owner", nil
	}
}

type fieldStamp struct {
	hlc, revision, version int64
	node                   string
	deleted                bool
}

func (s fieldStamp) accepts(hlc int64, node string, version int64) bool {
	order := compareStamp(s.hlc, s.node, hlc, node)
	return order < 0 || order == 0 && s.version == version
}

func clockFor(ctx context.Context, tx *sql.Tx, table string, pk []byte, column string) (fieldStamp, error) {
	var stamp fieldStamp
	err := tx.QueryRowContext(ctx, `SELECT hlc,revision,version,node,deleted FROM field_clock WHERE "table"=? AND pk=? AND "column"=?`, table, pk, column).Scan(&stamp.hlc, &stamp.revision, &stamp.version, &stamp.node, &stamp.deleted)
	if errors.Is(err, sql.ErrNoRows) {
		err = nil
	}
	return stamp, err
}

func (r *Replicator) resolveStoredFieldConflict(ctx context.Context, tx *sql.Tx, c receivedChange, incoming fieldStamp, effectiveHLC int64, effectiveNode string) (fieldDecision, error) {
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.typedFieldConflict && ctx.Value(dbApplyKey{}) == true {
		result, err := tx.ExecContext(withDBOp(ctx, dbReadFieldConflict), "", c.Table, c.PK, c.Column,
			incoming.hlc, incoming.node, incoming.version, incoming.revision, effectiveHLC, effectiveNode)
		if err != nil {
			return 0, err
		}
		decision, err := result.RowsAffected()
		return fieldDecision(decision), err
	}
	current, err := clockFor(ctx, tx, c.Table, c.PK, c.Column)
	if err != nil {
		return 0, err
	}
	row := current
	if c.Column != "-1" {
		row, err = clockFor(ctx, tx, c.Table, c.PK, "-1")
		if err != nil {
			return 0, err
		}
	}
	if row.hlc == 0 {
		// Collected clocks still have their immutable delete in the log so a
		// previously disconnected replica cannot resurrect older rows.
		err = tx.QueryRowContext(ctx, `SELECT hlc,node FROM sync_log WHERE "table"=? AND pk=? AND op IN ('delete','seed_delete')
		ORDER BY hlc DESC,node DESC LIMIT 1`, c.Table, c.PK).Scan(&row.hlc, &row.node)
		if err == nil {
			row.deleted = true
		} else if !errors.Is(err, sql.ErrNoRows) {
			return 0, err
		}
	}
	return r.resolveFieldConflict(ctx, current, row, incoming, effectiveHLC, effectiveNode)
}

func (r *Replicator) applyField(ctx context.Context, tx *sql.Tx, version int64, c receivedChange) (bool, string, error) {
	f := r.s.fields[c.Table]
	ok, reason, err := r.authorize(ctx, tx, f, c)
	if !ok || err != nil {
		return false, reason, err
	}

	if c.Table == "conversation_events" {
		return r.applyEvent(ctx, tx, version, c)
	}

	hlc, node := c.ColVersion, c.Node
	// Legacy backfills inherit the creation stamp so they cannot outlive a reset.
	if c.Table == "users" && c.Column == "incarnation" {
		if id, ok := c.value.(string); ok && strings.HasPrefix(id, "legacy:") {
			err := tx.QueryRowContext(withApplyOp(ctx, dbReadLegacyStamp), `SELECT creation.hlc,creation.node FROM users
			JOIN field_clock AS creation ON creation."table"='users' AND creation.pk=? AND creation."column"='-row'
			WHERE email=? AND incarnation='' AND 'legacy:'||hex(json_array(email,created_at))=?`, c.PK, c.keys[0], id).Scan(&hlc, &node)
			if errors.Is(err, sql.ErrNoRows) {
				return false, "", nil
			}
			if err != nil {
				return false, "", err
			}
		}
	}
	var revision int64
	if key := f.renew[c.Column]; key != "" {
		if text, ok := c.value.(string); ok {
			var data map[string]json.RawMessage
			if json.Unmarshal([]byte(text), &data) == nil && len(data[key]) > 0 {
				if json.Unmarshal(data[key], &revision) != nil || revision < 0 {
					return false, "invalid credential revision", nil
				}
			}
		}
	}
	deleted := c.Op == "delete" || c.Op == "seed_delete" || c.Op == "prune"

	decision, err := r.resolveStoredFieldConflict(ctx, tx, c,
		fieldStamp{hlc: c.ColVersion, node: c.Node, version: version, revision: revision}, hlc, node)
	if err != nil {
		return false, "", err
	}
	if decision == blockedByTombstone {
		return false, "", nil
	}
	wins := decision == fieldWins
	if c.Table == "crew_memories" && c.Column == "state" {
		wins, err = crewMemoryStateWins(ctx, tx, c, wins)
		if err != nil {
			return false, "", err
		}
	}
	if !wins {
		return false, "", nil
	}
	clock := []any{c.Table, c.PK, c.Column, hlc, node, c.SiteID, version, revision}
	if driver, ok := r.s.DB.Driver().(dbConnector); ok && (driver.lib.typedFieldWrite || driver.lib.fieldWrite) && ctx.Value(dbApplyKey{}) == true {
		var op dbStatementOp
		var query string
		var args []any
		if driver.lib.typedFieldWrite {
			op, query = dbTypedFieldWrite, "put"
			args = append(clock, c.keys...)
			if deleted {
				query = "delete"
			} else if c.Column != "-row" {
				args = append(args, c.value)
			}
		} else {
			op = dbApplyField
			var rowArgs []any
			query, rowArgs = fieldRowMutation(f, c, deleted)
			if deleted {
				rowArgs = deleteRowArgs(f, c)
			}
			args = append(append(clock, deleted), rowArgs...)
		}
		result, err := tx.ExecContext(withDBOp(ctx, op), query, args...)
		if err != nil {
			return false, "", err
		}
		written, err := result.RowsAffected()
		if written == 0 {
			return false, rejectedFieldValue, err
		}
		return err == nil, "", err
	}
	rowSQL, rowArgs := fieldRowMutation(f, c, deleted)
	if deleted {
		err = applyDelete(ctx, tx, f, c, rowSQL)
	} else {
		_, err = tx.ExecContext(ctx, rowSQL, rowArgs...)
		err = fieldRowError(err)
	}
	if errors.Is(err, errFieldConstraint) {
		return false, rejectedFieldValue, nil
	}
	if err != nil {
		return false, "", err
	}
	if _, err := tx.ExecContext(ctx, fieldClockWrite, append(clock, deleted)...); err != nil {
		return false, "", err
	}
	if strings.HasPrefix(c.Table, "registry_") {
		if _, err := tx.ExecContext(ctx, registryVersionWrite, c.Table, version); err != nil {
			return false, "", err
		}
	}
	return true, "", nil
}

const fieldClockWrite = `INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision,deleted)
	VALUES (?,?,?,?,?,?,?,?,?) ON CONFLICT("table",pk,"column") DO UPDATE SET
	hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,version=excluded.version,revision=excluded.revision,deleted=excluded.deleted`

const registryVersionWrite = `INSERT INTO sync_table_versions("table",version) VALUES (?,?)
		ON CONFLICT("table") DO UPDATE SET version=version+1`

func fieldRowMutation(f tableFields, c receivedChange, deleted bool) (string, []any) {
	if deleted {
		return "DELETE FROM " + ident(c.Table) + " WHERE " + f.where(), nil
	}
	columns := slices.Clone(f.keys)
	values := slices.Clone(c.keys)
	onConflict := "DO NOTHING"
	if c.Column != "-row" {
		columns = append(columns, c.Column)
		values = append(values, c.value)
		onConflict = "DO UPDATE SET " + ident(c.Column) + "=excluded." + ident(c.Column)
	}
	for i, col := range columns {
		columns[i] = ident(col)
	}
	marks := strings.TrimSuffix(strings.Repeat("?,", len(values)), ",")
	return "INSERT INTO " + ident(c.Table) + "(" + strings.Join(columns, ",") + ") VALUES (" + marks + ") ON CONFLICT " + onConflict, values
}

const (
	deleteFieldCondition = ` WHERE "table"=? AND pk=? AND "column"<>'-1'`
	deleteOlderCondition = deleteFieldCondition + ` AND (hlc,node)<=(?,?)`
	deleteHasNewer       = `SELECT EXISTS(SELECT 1 FROM field_clock` + deleteFieldCondition + ` AND (hlc,node)>(?,?))`
	deleteOldColumns     = `SELECT "column" FROM field_clock` + deleteOlderCondition
	deleteOldClocks      = "DELETE FROM field_clock" + deleteOlderCondition
	deleteAllClocks      = "DELETE FROM field_clock" + deleteFieldCondition
)

func deleteRowArgs(f tableFields, c receivedChange) []any {
	args := []any{"UPDATE " + ident(c.Table) + " SET ", " WHERE " + f.where(), c.Op == "prune", int64(len(c.keys)), c.ColVersion, c.Node}
	args = append(args, c.keys...)
	for _, col := range f.columns {
		if def := f.defaults[col]; def != "" {
			args = append(args, col, ident(col)+"="+def)
		}
	}
	return args
}

// A delete resets prior fields. Edits ordered after it survive regardless of
// the order two origins are applied in.
func applyDelete(ctx context.Context, tx *sql.Tx, f tableFields, c receivedChange, deleteRow string) error {
	stamp := []any{c.Table, c.PK, c.ColVersion, c.Node}
	prune := c.Op == "prune"
	var newer bool
	if !prune {
		if err := tx.QueryRowContext(ctx, deleteHasNewer, stamp...).Scan(&newer); err != nil {
			return err
		}
	}
	if !newer {
		if _, err := tx.ExecContext(ctx, deleteRow, c.keys...); err != nil {
			return fieldRowError(err)
		}
		_, err := tx.ExecContext(ctx, deleteAllClocks, stamp[:2]...)
		return err
	}
	rows, err := tx.QueryContext(ctx, deleteOldColumns, stamp...)
	if err != nil {
		return err
	}
	var resets []string
	for rows.Next() {
		var col string
		if err := rows.Scan(&col); err != nil {
			rows.Close()
			return err
		}
		if def := f.defaults[col]; def != "" {
			resets = append(resets, ident(col)+"="+def)
		}
	}
	if err := errors.Join(rows.Err(), rows.Close()); err != nil {
		return err
	}
	if len(resets) > 0 {
		if _, err := tx.ExecContext(ctx, "UPDATE "+ident(c.Table)+" SET "+strings.Join(resets, ",")+" WHERE "+f.where(), c.keys...); err != nil {
			return fieldRowError(err)
		}
	}
	_, err = tx.ExecContext(ctx, deleteOldClocks, stamp...)
	return err
}

func compareStamp(aHLC int64, aNode string, bHLC int64, bNode string) int {
	return cmp.Or(cmp.Compare(aHLC, bHLC), cmp.Compare(aNode, bNode))
}

func (r *Replicator) applyEvent(ctx context.Context, tx *sql.Tx, version int64, c receivedChange) (bool, string, error) {
	if c.Op != "seed_delete" {
		handled, journaled, reason, err := r.preserveArchiveEdit(ctx, tx, c)
		if handled || reason != "" || err != nil {
			return journaled, reason, err
		}
	}
	changed, err := r.writeEvent(ctx, tx, version, c)
	return changed, "", err
}

// A collected clock still has its immutable delete in the relay log. A prune
// with a verified archive proof can consume the live row regardless of HLC.
const eventApplyDecision = `SELECT coalesce(
    (SELECT (hlc,node)<(?2,?3) OR (hlc,node)=(?2,?3) AND version=?4 FROM event_clock WHERE pk=?1),
    (SELECT (hlc,node)<(?2,?3) OR (hlc,node)=(?2,?3) AND ?4=0 FROM sync_log
     WHERE "table"='conversation_events' AND pk=?1 AND op IN ('delete','seed_delete') ORDER BY hlc DESC,node DESC LIMIT 1),
    (0,'')<(?2,?3) OR (0,'')=(?2,?3) AND ?4=0) OR ?5`

const eventApplyDelete = "DELETE FROM conversation_events WHERE session_id=? AND seq=?"
const eventApplyPut = `INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)
    ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body`
const eventApplyClock = `INSERT INTO event_clock(pk,hlc,node,origin,version,deleted) VALUES (?,?,?,?,?,?)
    ON CONFLICT(pk) DO UPDATE SET hlc=excluded.hlc,node=excluded.node,origin=excluded.origin,
    version=excluded.version,visibility=0,deleted=excluded.deleted`

func (r *Replicator) writeEvent(ctx context.Context, tx *sql.Tx, version int64, c receivedChange) (bool, error) {
	deleted := c.Op == "delete" || c.Op == "seed_delete" || c.Op == "prune"
	decision := []any{c.PK, c.ColVersion, c.Node, version, c.Op == "prune"}
	clock := []any{c.PK, c.ColVersion, c.Node, c.SiteID, version, deleted}
	query, body := eventApplyDelete, c.keys
	if !deleted {
		query, body = eventApplyPut, []any{c.keys[0], c.keys[1], c.value}
	}
	driver, native := r.s.DB.Driver().(dbConnector)
	if native && (driver.lib.typedEventApply || driver.lib.eventApply) && ctx.Value(dbApplyKey{}) == true {
		op := dbStatementOp(dbApplyEvent)
		var args []any
		if driver.lib.typedEventApply {
			op = dbApplyTypedEvent
			switch {
			case c.Op == "prune":
				query = "prune"
			case deleted:
				query = "delete"
			default:
				query = "put"
			}
			args = append([]any{c.PK, c.ColVersion, c.Node, c.SiteID, version}, body...)
		} else {
			args = make([]any, 0, len(decision)+len(body)+len(clock))
			args = append(args, decision...)
			args = append(args, body...)
			args = append(args, clock...)
		}
		result, err := tx.ExecContext(withDBOp(ctx, op), query, args...)
		if err != nil {
			return false, err
		}
		count, err := result.RowsAffected()
		return count != 0, err
	}
	var accepted bool
	if err := tx.QueryRowContext(ctx, eventApplyDecision, decision...).Scan(&accepted); err != nil || !accepted {
		return false, err
	}
	if _, err := tx.ExecContext(ctx, query, body...); err != nil {
		return false, err
	}
	_, err := tx.ExecContext(ctx, eventApplyClock, clock...)
	return true, err
}

// A deferred batch has already passed the change watcher. Publish another
// local notification when its fields become visible.
func (r *Replicator) completeReplay(ctx context.Context, tx *sql.Tx, id int64, visible []receivedChange) error {
	driver, native := r.s.DB.Driver().(dbConnector)
	if native && driver.lib.completeReplay && ctx.Value(dbApplyKey{}) == true {
		args := make([]any, 1, 1+3*len(visible))
		args[0] = id
		for _, change := range visible {
			var eventKey []byte
			if change.Table == "conversation_events" {
				eventKey = change.PK
			}
			args = append(args, change.Table, change.Column, eventKey)
		}
		_, err := tx.ExecContext(withDBOp(ctx, dbApplyCompleteReplay), "", args...)
		return err
	}
	if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyDeleteDeferred), "DELETE FROM sync_deferred WHERE id=?", id); err != nil {
		return err
	}
	if len(visible) == 0 {
		return nil
	}
	var version int64
	if err := tx.QueryRowContext(withApplyOp(ctx, dbApplyReplayVersion), `UPDATE sqlite_sequence SET seq=seq+1 WHERE name='sync_batches' RETURNING seq`).Scan(&version); err != nil {
		return err
	}
	for _, c := range visible {
		if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyRecordReplay), `INSERT OR IGNORE INTO sync_replayed(batch,"table","column") VALUES (?,?,?)`,
			version, c.Table, c.Column); err != nil {
			return err
		}
		if c.Table == "conversation_events" {
			if _, err := tx.ExecContext(withApplyOp(ctx, dbApplyReplayVisibility), "UPDATE event_clock SET visibility=? WHERE pk=?", version, c.PK); err != nil {
				return err
			}
		}
	}
	return nil
}
