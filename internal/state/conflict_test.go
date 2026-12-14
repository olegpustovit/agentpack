package state

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"os"
	"strings"
	"testing"
)

func requireNativeFieldConflict(t *testing.T) *dbLibrary {
	t.Helper()
	lib := stateDBLibrary()
	if lib != nil && lib.fieldConflict != nil {
		return lib
	}
	if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" {
		t.Fatal("requested native library lacks field conflict resolution")
	}
	t.Skip("native field conflict resolution unavailable")
	return nil
}

func TestNativeFieldConflictMatchesGo(t *testing.T) {
	lib := requireNativeFieldConflict(t)
	r := newReplicator(&Store{nativeFieldConflict: lib.fieldConflict})
	ctx := context.WithValue(t.Context(), dbApplyKey{}, true)
	current := fieldStamp{hlc: 5, node: "a", version: 9, revision: 2}
	binaryNode := string([]byte{'a', 0, 255})
	for _, tc := range []struct {
		name          string
		row, incoming fieldStamp
		effectiveHLC  int64
		effectiveNode string
		want          fieldDecision
	}{
		{"revision beats clock", fieldStamp{}, fieldStamp{hlc: 1, node: "a", version: 9, revision: 3}, 1, "a", fieldWins},
		{"clock cannot beat revision", fieldStamp{}, fieldStamp{hlc: 9, node: "z", version: 9, revision: 1}, 9, "z", fieldLoses},
		{"binary node breaks clock tie", fieldStamp{}, fieldStamp{hlc: 5, node: binaryNode, version: 1, revision: 2}, 5, binaryNode, fieldWins},
		{"same batch can repeat", fieldStamp{}, current, 5, "a", fieldWins},
		{"same stamp cannot switch batch", fieldStamp{}, fieldStamp{hlc: 5, node: "a", version: 10, revision: 2}, 5, "a", fieldLoses},
		{"tombstone overrides renewal", fieldStamp{hlc: 8, node: "a", deleted: true}, fieldStamp{hlc: 7, node: "z", revision: 8}, 7, "z", blockedByTombstone},
		{"effective stamp gates legacy backfill", fieldStamp{hlc: 8, node: "a", deleted: true}, fieldStamp{hlc: 9, node: "a", version: 10, revision: 2}, 7, "a", blockedByTombstone},
		{"field rank still uses original stamp", fieldStamp{hlc: 4, node: "a", deleted: true}, fieldStamp{hlc: 9, node: "a", version: 10, revision: 2}, 5, "a", fieldWins},
	} {
		t.Run(tc.name, func(t *testing.T) {
			fallback := decideFieldConflict(current, tc.row, tc.incoming, tc.effectiveHLC, tc.effectiveNode)
			native, err := r.resolveFieldConflict(ctx, current, tc.row, tc.incoming, tc.effectiveHLC, tc.effectiveNode)
			if err != nil || native != tc.want || fallback != tc.want {
				t.Fatalf("native=%d Go=%d want=%d err=%v", native, fallback, tc.want, err)
			}
		})
	}
}

func TestNativeStoredFieldConflictMatchesGo(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.typedFieldConflict {
		if os.Getenv("AGENTPACK_REQUIRE_DB_STORED_FIELD_CONFLICT") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks stored field conflict arbitration")
		}
		t.Skip("native stored field conflict arbitration unavailable")
	}
	s := originStore(t, "receiver")
	ctx := t.Context()
	native := context.WithValue(ctx, dbApplyKey{}, true)
	pk := []byte(`["field"]`)
	change := receivedChange{Change: Change{Table: "mesh_settings", PK: pk, Column: "value"}}
	executeSQL(t, s, `INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,revision)
		VALUES ('mesh_settings',?,'value',10,'n',zeroblob(16),4,3)`, pk)
	err := s.WriteTransaction(ctx, func(tx *sql.Tx) error {
		check := func(incoming fieldStamp, effective int64, effectiveNode string, want fieldDecision) {
			t.Helper()
			goDecision, goErr := s.Replicator().resolveStoredFieldConflict(ctx, tx, change, incoming, effective, effectiveNode)
			rustDecision, rustErr := s.Replicator().resolveStoredFieldConflict(native, tx, change, incoming, effective, effectiveNode)
			if goErr != nil || rustErr != nil || goDecision != want || rustDecision != want {
				t.Fatalf("incoming=%+v effective=%d/%q Go=%d %v native=%d %v want=%d", incoming, effective, effectiveNode, goDecision, goErr, rustDecision, rustErr, want)
			}
		}
		check(fieldStamp{hlc: 10, node: "n", version: 4, revision: 3}, 10, "n", fieldWins)
		check(fieldStamp{hlc: 10, node: "n", version: 5, revision: 3}, 10, "n", fieldLoses)
		check(fieldStamp{hlc: 9, node: "n", version: 5, revision: 4}, 9, "n", fieldWins)
		if _, err := tx.ExecContext(ctx, `INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version,deleted)
			VALUES ('mesh_settings',?,'-1',20,CAST(X'6E00FF' AS TEXT),zeroblob(16),7,1)`, pk); err != nil {
			return err
		}
		binaryNode := string([]byte{'n', 0, 255})
		newer := fieldStamp{hlc: 22, node: "n", version: 7, revision: 4}
		check(newer, 20, "n", blockedByTombstone)
		check(newer, 20, binaryNode, fieldWins)
		if _, err := tx.ExecContext(ctx, `DELETE FROM field_clock WHERE "column"='-1'`); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `INSERT INTO sync_log(batch,"table",pk,"column",hlc,node,op)
			VALUES (1,'mesh_settings',?,'-1',20,'a','delete'),(1,'mesh_settings',?,'-1',20,'n','seed_delete')`, pk, pk); err != nil {
			return err
		}
		check(newer, 20, "b", blockedByTombstone)
		check(newer, 20, "n", blockedByTombstone)
		check(newer, 20, binaryNode, fieldWins)
		change.Column = "-1"
		check(newer, 20, "n", blockedByTombstone)
		check(newer, 21, "n", fieldWins)
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	change.Column = "value"
	err = s.WriteTransaction(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx, "UPDATE field_clock SET revision='invalid' WHERE pk=?", pk); err != nil {
			return err
		}
		_, err := s.Replicator().resolveStoredFieldConflict(native, tx, change, fieldStamp{hlc: 25, node: "n", version: 8}, 25, "n")
		return err
	})
	if err == nil || !strings.Contains(err.Error(), "invalid stored field clock") {
		t.Fatalf("expected the invalid clock to fail the transaction: %v", err)
	}
	var revision int64
	if err := s.Reader.QueryRow("SELECT revision FROM field_clock WHERE pk=?", pk).Scan(&revision); err != nil || revision != 3 {
		t.Fatalf("stored revision after rollback = %d: %v", revision, err)
	}
}

func TestHistoricalOwnerProofAfterHandoff(t *testing.T) {
	stores := originStores(t, "old", "new")
	checkHistoricalOwnerProof(t, stores[0], stores[1])
}

func checkHistoricalOwnerProof(t *testing.T, sender, receiver *Store) {
	t.Helper()
	ctx := t.Context()
	site, err := sender.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	executeSQL(t, sender, "INSERT INTO sessions(id,node_id) VALUES ('chat','old')")
	executeSQL(t, sender, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',1,'earlier event')")
	executeSQL(t, sender, "INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',2,'missing proof')")
	executeSQL(t, sender, "UPDATE sessions SET node_id='new' WHERE id='chat'")
	deliver := func(seq int64, removeProof bool) []RejectedChange {
		t.Helper()
		var wire bytes.Buffer
		if err := sender.Replicator().WriteLogBatch(ctx, site, seq, &wire); err != nil {
			t.Fatal(err)
		}
		var changes []Change
		if err := json.Unmarshal(wire.Bytes(), &changes); err != nil {
			t.Fatal(err)
		}
		if removeProof {
			if len(changes) != 1 || changes[0].OwnerHLC <= 1 {
				t.Fatalf("unexpected historical proof fixture: %#v", changes)
			}
			// The old owner claims a generation that the receiver never observed.
			changes[0].OwnerHLC--
		}
		rejected, err := receiver.Replicator().ApplyLog(ctx, changes, site, seq)
		if err != nil {
			t.Fatal(err)
		}
		if seq == 2 {
			var relayed bytes.Buffer
			if err := receiver.Replicator().WriteLogBatch(ctx, site, seq, &relayed); err != nil || !bytes.Equal(wire.Bytes(), relayed.Bytes()) {
				t.Fatalf("historical event relay differs from original wire: %v", err)
			}
		}
		return rejected
	}
	for _, seq := range []int64{1, 4, 2} {
		if rejected := deliver(seq, false); len(rejected) != 0 {
			t.Fatalf("batch %d: rejected=%v", seq, rejected)
		}
	}
	rejected := deliver(3, true)
	if len(rejected) != 1 || rejected[0].Reason != "owned field conflicts with the session owner" {
		t.Fatalf("missing historical proof: rejected=%v", rejected)
	}
	var owner, body string
	var count int
	if err := receiver.Reader.QueryRow("SELECT node_id,(SELECT body FROM conversation_events WHERE session_id='chat' AND seq=1),(SELECT count(*) FROM conversation_events WHERE session_id='chat') FROM sessions WHERE id='chat'").Scan(&owner, &body, &count); err != nil || owner != "new" || body != "earlier event" || count != 1 {
		t.Fatalf("owner=%q body=%q events=%d err=%v", owner, body, count, err)
	}
	next, err := receiver.Replicator().Position(ctx, site)
	if err != nil || next != 4 {
		t.Fatalf("late delivery changed cursor: %d %v", next, err)
	}
	// An already-existing receiver can write immediately after it becomes owner.
	executeSQL(t, receiver, "UPDATE sessions SET state='started' WHERE id='chat'")
	receiverSite, err := receiver.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if rejected := pullLog(t, receiver, sender, receiverSite); len(rejected) != 0 {
		t.Fatalf("new owner rejections: %v", rejected)
	}
	var state string
	if err := sender.Reader.QueryRow("SELECT state FROM sessions WHERE id='chat'").Scan(&state); err != nil || state != "started" {
		t.Fatalf("new owner state=%q err=%v", state, err)
	}

}

func TestNativeSessionOwnerMatchesGo(t *testing.T) {
	lib := requireNativeFieldConflict(t)
	if lib.sessionOwner == nil {
		if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			t.Fatal("requested native library lacks session owner arbitration")
		}
		t.Skip("native session owner arbitration unavailable")
	}
	for _, c := range []struct {
		flags              uint32
		owner, seen, write int64
		want               sessionOwnerDecision
	}{
		{sessionOwnerMatches, 7, 9, 10, sessionOwnerAllowed},
		{sessionOwnerMissing | sessionOwnerInsert, 0, 7, 9, sessionOwnerAllowed},
		{sessionOwnerMissing, 0, 7, 9, sessionOwnerPending},
		{sessionOwnerInsert, 8, 7, 7, sessionOwnerNeedsProof},
		{0, 8, 7, 8, sessionOwnerNeedsProof},
		{0, 8, 7, 9, sessionOwnerRejected},
		{0, 8, 0, 7, sessionOwnerRejected},
		{0, 8, 8, 8, sessionOwnerRejected},
	} {
		goDecision := decideSessionOwner(c.flags, c.owner, c.seen, c.write)
		native := sessionOwnerDecision(lib.sessionOwner(c.flags, c.owner, c.seen, c.write))
		if goDecision != c.want || native != c.want {
			t.Errorf("facts %+v: Go=%d native=%d", c, goDecision, native)
		}
	}
}

func TestNativeStoredSessionOwnerMatchesGo(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.typedSessionOwner {
		if os.Getenv("AGENTPACK_REQUIRE_DB_STORED_SESSION_OWNER") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks stored session ownership arbitration")
		}
		t.Skip("native stored session ownership arbitration unavailable")
	}
	s := originStore(t, "receiver")
	ctx := t.Context()
	native := context.WithValue(ctx, dbApplyKey{}, true)
	executeSQL(t, s, "INSERT INTO sessions(id,node_id) VALUES ('7','new')")
	executeSQL(t, s, `UPDATE field_clock SET hlc=20 WHERE "table"='sessions' AND "column"='node_id'`)
	executeSQL(t, s, `INSERT INTO sync_log(batch,"table",pk,"column",hlc,node,value,op)
		VALUES (1,'sessions',CAST(json_array('7') AS BLOB),'node_id',10,'old','old','insert')`)
	tests := []struct {
		name, table, op, owner string
		key                    any
		seen, stamp            int64
		want                   sessionOwnerDecision
	}{
		{"same owner", "sessions", "update", "new", "7", 30, 30, sessionOwnerAllowed},
		{"missing session insert", "sessions", "insert", "old", "other", 10, 10, sessionOwnerAllowed},
		{"missing conversation dependency", "conversation_events", "insert", "old", "other", 10, 10, sessionOwnerPending},
		{"future handoff", "conversation_events", "insert", "old", "7", 21, 21, sessionOwnerPending},
		{"historical owner", "conversation_events", "insert", "old", "7", 10, 20, sessionOwnerAllowed},
		{"different historical author", "conversation_events", "insert", "stranger", "7", 10, 19, sessionOwnerRejected},
		{"unproven historical generation", "conversation_events", "insert", "old", "7", 11, 19, sessionOwnerRejected},
		{"historical key preserves integer encoding", "conversation_events", "insert", "old", int64(7), 10, 19, sessionOwnerRejected},
		{"old owner wrote after handoff", "conversation_events", "insert", "old", "7", 10, 21, sessionOwnerRejected},
	}
	if err := s.WriteTransaction(ctx, func(tx *sql.Tx) error {
		for _, tc := range tests {
			t.Run(tc.name, func(t *testing.T) {
				c := receivedChange{Change: Change{Table: tc.table, Op: tc.op, Owner: tc.owner, OwnerHLC: tc.seen, ColVersion: tc.stamp}, keys: []any{tc.key}}
				fallback, goErr := s.Replicator().resolveStoredSessionOwner(ctx, tx, c)
				got, nativeErr := s.Replicator().resolveStoredSessionOwner(native, tx, c)
				if goErr != nil || nativeErr != nil || fallback != tc.want || got != tc.want {
					t.Fatalf("Go=%d %v native=%d %v want=%d", fallback, goErr, got, nativeErr, tc.want)
				}
			})
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	err := s.WriteTransaction(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx, `UPDATE field_clock SET hlc='invalid' WHERE "table"='sessions' AND "column"='node_id'`); err != nil {
			return err
		}
		c := receivedChange{Change: Change{Table: "sessions", Op: "update", Owner: "new", ColVersion: 30}, keys: []any{"7"}}
		_, err := s.Replicator().resolveStoredSessionOwner(native, tx, c)
		return err
	})
	if err == nil || !strings.Contains(err.Error(), "invalid stored session owner clock") {
		t.Fatalf("expected the invalid owner clock to fail the transaction: %v", err)
	}
	var hlc int64
	if err := s.Reader.QueryRow(`SELECT hlc FROM field_clock WHERE "table"='sessions' AND "column"='node_id'`).Scan(&hlc); err != nil || hlc != 20 {
		t.Fatalf("owner clock after rollback = %d: %v", hlc, err)
	}
}

func TestMixedBackendConflictResolution(t *testing.T) {
	lib := requireNativeFieldConflict(t)
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	for _, order := range []struct{ name, first, second string }{{"go-first", "go", ""}, {"native-first", "", "go"}} {
		t.Run(order.name, func(t *testing.T) {
			withBackend := func(t *testing.T, mode, name string) *Store {
				t.Helper()
				t.Setenv("AGENTPACK_IMPL_DB", mode)
				store := originStore(t, name)
				if got := store.nativeFieldConflict != nil; got != (mode != "go") {
					t.Fatalf("peer %s: native=%t", name, got)
				}
				// Typed arbitration bypasses the standalone comparator.
				if resolve := store.nativeFieldConflict; resolve != nil && !lib.typedFieldConflict {
					calls := 0
					store.nativeFieldConflict = func(input *dbFieldConflict) int32 {
						calls++
						return resolve(input)
					}
					t.Cleanup(func() {
						if calls == 0 {
							t.Errorf("peer %s never called native field arbitration", name)
						}
					})
				}
				return store
			}
			t.Run("revision and node tie", func(t *testing.T) {
				checkOriginRenewal(t, withBackend(t, order.first, "a"), withBackend(t, order.second, "b"))
			})
			t.Run("ownership and delayed handoff", func(t *testing.T) {
				checkOriginOwnership(t, withBackend(t, order.first, "a"), withBackend(t, order.second, "b"), withBackend(t, order.first, "c"))
			})
			t.Run("historical proof after handoff", func(t *testing.T) {
				sender, receiver := withBackend(t, order.first, "old"), withBackend(t, order.second, "new")
				for _, peer := range []*Store{sender, receiver} {
					if resolve := peer.nativeSessionOwner; resolve != nil && !lib.typedSessionOwner {
						calls := 0
						peer.nativeSessionOwner = func(flags uint32, owner, seen, change int64) int32 {
							calls++
							return resolve(flags, owner, seen, change)
						}
						t.Cleanup(func() {
							if calls == 0 {
								t.Error("receiver never called native owner arbitration")
							}
						})
					}
				}
				checkHistoricalOwnerProof(t, sender, receiver)
			})
			t.Run("retained delete defeats stale origin", func(t *testing.T) {
				a, b := withBackend(t, order.first, "a"), withBackend(t, order.second, "b")
				ctx := t.Context()
				as, err := a.SiteID(ctx)
				if err != nil {
					t.Fatal(err)
				}
				bs, err := b.SiteID(ctx)
				if err != nil {
					t.Fatal(err)
				}
				executeSQL(t, a, "UPDATE sync_meta SET hlc=200000000000000000 WHERE id=1; INSERT INTO mesh_settings VALUES ('removed','old');")
				executeSQL(t, b, "UPDATE sync_meta SET hlc=200000000000000010 WHERE id=1; INSERT INTO mesh_settings VALUES ('removed','newer'); DELETE FROM mesh_settings WHERE key='removed';")
				high, err := b.Replicator().Position(ctx, bs)
				if err != nil {
					t.Fatal(err)
				}
				if err := b.Replicator().Acknowledge(ctx, "a", bs, high); err != nil {
					t.Fatal(err)
				}
				var tombstones int
				if err := b.Reader.QueryRow("SELECT count(*) FROM field_clock WHERE deleted").Scan(&tombstones); err != nil || tombstones != 0 {
					t.Fatalf("compacted tombstones=%d err=%v", tombstones, err)
				}
				if rejects := pullLog(t, a, b, as); len(rejects) != 0 {
					t.Fatalf("stale row rejections: %v", rejects)
				}
				if rejects := pullLog(t, b, a, bs); len(rejects) != 0 {
					t.Fatalf("delete rejections: %v", rejects)
				}
				for _, store := range []*Store{a, b} {
					err := store.Reader.QueryRow("SELECT value FROM mesh_settings WHERE key='removed'").Scan(new(string))
					if !errors.Is(err, sql.ErrNoRows) {
						t.Fatalf("stale row survived: %v", err)
					}
				}
			})
		})
	}
}
