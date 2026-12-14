package state

import (
	"context"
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
