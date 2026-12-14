package state

import (
	"context"
	"database/sql"
	"errors"
	"os"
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

func TestMixedBackendConflictResolution(t *testing.T) {
	requireNativeFieldConflict(t)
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
				if resolve := store.nativeFieldConflict; resolve != nil {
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
