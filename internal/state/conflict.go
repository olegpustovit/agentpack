package state

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"runtime"
	"unsafe"
)

type fieldDecision int32

const (
	blockedByTombstone fieldDecision = iota
	fieldLoses
	fieldWins
)

// A legacy incarnation can use a different stamp for the row tombstone gate.
// Field ranking always compares the original incoming stamp and revision.
func decideFieldConflict(current, row, incoming fieldStamp, effectiveHLC int64, effectiveNode string) fieldDecision {
	if row.deleted && !row.accepts(effectiveHLC, effectiveNode, incoming.version) {
		return blockedByTombstone
	}
	if incoming.revision > current.revision || incoming.revision == current.revision && current.accepts(incoming.hlc, incoming.node, incoming.version) {
		return fieldWins
	}
	return fieldLoses
}

// Fixed layout of the libap_db conflict ABI. Node identifiers compare as bytes,
// including historic IDs that might not decode as UTF-8.
type dbFieldConflict struct {
	currentHLC, currentVersion, currentRevision    int64
	currentNode                                    dbBuffer
	rowHLC, rowVersion                             int64
	rowNode                                        dbBuffer
	incomingHLC, incomingVersion, incomingRevision int64
	incomingNode                                   dbBuffer
	effectiveHLC                                   int64
	effectiveNode                                  dbBuffer
	rowDeleted                                     uint8
}

func (r *Replicator) resolveFieldConflict(ctx context.Context, current, row, incoming fieldStamp, effectiveHLC int64, effectiveNode string) (fieldDecision, error) {
	resolve := r.s.nativeFieldConflict
	if ctx.Value(dbApplyKey{}) != true || resolve == nil {
		return decideFieldConflict(current, row, incoming, effectiveHLC, effectiveNode), nil
	}
	nodeBuffer := func(node string) dbBuffer { return dbBuffer{ptr: unsafe.StringData(node), len: uintptr(len(node))} }
	input := dbFieldConflict{
		currentHLC: current.hlc, currentVersion: current.version, currentRevision: current.revision, currentNode: nodeBuffer(current.node),
		rowHLC: row.hlc, rowVersion: row.version, rowNode: nodeBuffer(row.node),
		incomingHLC: incoming.hlc, incomingVersion: incoming.version, incomingRevision: incoming.revision, incomingNode: nodeBuffer(incoming.node),
		effectiveHLC: effectiveHLC, effectiveNode: nodeBuffer(effectiveNode),
	}
	if row.deleted {
		input.rowDeleted = 1
	}
	result := fieldDecision(resolve(&input))
	runtime.KeepAlive(&input)
	if result < blockedByTombstone || result > fieldWins {
		return 0, fmt.Errorf("libap_db field conflict decision %d", result)
	}
	return result, nil
}

type sessionOwnerDecision int32

const (
	sessionOwnerRejected sessionOwnerDecision = iota
	sessionOwnerAllowed
	sessionOwnerPending
	sessionOwnerNeedsProof
)

const (
	sessionOwnerMatches uint32 = 1 << iota
	sessionOwnerMissing
	sessionOwnerInsert
)

func decideSessionOwner(flags uint32, ownerHLC, seenOwnerHLC, changeHLC int64) sessionOwnerDecision {
	if flags&sessionOwnerMatches != 0 || flags&(sessionOwnerMissing|sessionOwnerInsert) == sessionOwnerMissing|sessionOwnerInsert {
		return sessionOwnerAllowed
	}
	if seenOwnerHLC > ownerHLC {
		return sessionOwnerPending
	}
	if seenOwnerHLC > 0 && seenOwnerHLC < ownerHLC && changeHLC <= ownerHLC {
		return sessionOwnerNeedsProof
	}
	return sessionOwnerRejected
}

func (r *Replicator) resolveSessionOwner(ctx context.Context, owner string, ownerHLC int64, c receivedChange) (sessionOwnerDecision, error) {
	var flags uint32
	if owner == c.Owner {
		flags |= sessionOwnerMatches
	}
	if owner == "" {
		flags |= sessionOwnerMissing
	}
	if c.Table == "sessions" && c.Op == "insert" {
		flags |= sessionOwnerInsert
	}
	resolve := r.s.nativeSessionOwner
	if ctx.Value(dbApplyKey{}) != true || resolve == nil {
		return decideSessionOwner(flags, ownerHLC, c.OwnerHLC, c.ColVersion), nil
	}
	result := sessionOwnerDecision(resolve(flags, ownerHLC, c.OwnerHLC, c.ColVersion))
	if result < sessionOwnerRejected || result > sessionOwnerNeedsProof {
		return 0, fmt.Errorf("libap_db session owner decision %d", result)
	}
	return result, nil
}

func (r *Replicator) resolveStoredSessionOwner(ctx context.Context, tx *sql.Tx, c receivedChange) (sessionOwnerDecision, error) {
	if driver, native := r.s.DB.Driver().(dbConnector); native && driver.lib.typedSessionOwner && ctx.Value(dbApplyKey{}) == true {
		result, err := tx.ExecContext(withDBOp(ctx, dbReadSessionOwner), "", c.keys[0], c.Owner, c.OwnerHLC, c.ColVersion,
			c.Table == "sessions" && c.Op == "insert")
		if err != nil {
			return sessionOwnerRejected, err
		}
		decision, err := result.RowsAffected()
		return sessionOwnerDecision(decision), err
	}
	var owner string
	var hlc int64
	err := tx.QueryRowContext(ctx, `SELECT s.node_id,coalesce(f.hlc,0) FROM sessions s LEFT JOIN field_clock f
	ON f."table"='sessions' AND f.pk=CAST(json_array(s.id) AS BLOB) AND f."column"='node_id' WHERE s.id=?`, c.keys[0]).Scan(&owner, &hlc)
	if err != nil && !errors.Is(err, sql.ErrNoRows) {
		return sessionOwnerRejected, err
	}
	decision, err := r.resolveSessionOwner(ctx, owner, hlc, c)
	if err != nil || decision != sessionOwnerNeedsProof {
		return decision, err
	}
	// Old owners may fill history from a generation recorded in the relay log.
	var wasOwner bool
	err = tx.QueryRowContext(ctx, `SELECT EXISTS(SELECT 1 FROM sync_log WHERE "table"='sessions'
	 AND pk=CAST(json_array(?) AS BLOB) AND "column"='node_id' AND hlc=? AND value=?)`,
		c.keys[0], c.OwnerHLC, c.Owner).Scan(&wasOwner)
	if wasOwner {
		return sessionOwnerAllowed, err
	}
	return sessionOwnerRejected, err
}
