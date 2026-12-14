package state

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestNativeApplyPersistenceMatchesGo(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.typedApply {
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			t.Fatal("requested native library lacks typed apply")
		}
		t.Skip("native typed apply unavailable")
	}
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	ctx := t.Context()
	stores := originStores(t, "source", "receiver")
	source, receiver := stores[0], stores[1]
	executeSQL(t, source, "UPDATE sync_meta SET hlc=200000000000000000 WHERE id=1")
	executeSQL(t, source, "BEGIN; INSERT INTO mesh_settings VALUES ('remove','value'); INSERT INTO agent_defaults VALUES ('typed-blob',X'00FF'); COMMIT;")
	executeSQL(t, source, "DELETE FROM mesh_settings WHERE key='remove'")
	site, err := source.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	wire, cursor, err := source.Replicator().ChangePage(ctx, 0, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	var page []Change
	if err := json.Unmarshal(wire, &page); err != nil {
		t.Fatal(err)
	}
	page = append(page, Change{Table: "invalid", DBVersion: cursor})

	// Native apply ops must run on the active writer transaction, and must
	// select their statement by ID even when no fallback SQL is available.
	op := withDBOp(ctx, dbApplyMergeHLC)
	if _, err := receiver.DB.ExecContext(op, "invalid fallback SQL", 99); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
		t.Fatalf("typed apply outside transaction: %v", err)
	}
	tx, err := receiver.DB.BeginTx(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := tx.ExecContext(op, "invalid fallback SQL", 99); err != nil {
		tx.Rollback()
		t.Fatal(err)
	}
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if err := receiver.Close(); err != nil {
		t.Fatal(err)
	}
	baseline, err := os.ReadFile(filepath.Join(receiver.home, "state.db"))
	if err != nil {
		t.Fatal(err)
	}

	type snapshot struct {
		relay                           string
		cursor, origin, hlc             int64
		quarantine, tombstones, batches int64
		rejected                        []RejectedChange
	}
	test := func() snapshot {
		t.Helper()
		home := t.TempDir()
		if err := os.WriteFile(filepath.Join(home, "state.db"), baseline, 0600); err != nil {
			t.Fatal(err)
		}
		store, err := Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		r := store.Replicator()
		var state snapshot
		state.rejected, err = r.ApplyPage(ctx, page, site, cursor)
		if err != nil {
			t.Fatal(err)
		}
		if _, err := r.ApplyPage(ctx, page, site, cursor); err != nil {
			t.Fatal(err)
		}
		relay, _, err := r.ChangePage(ctx, 0, nil, 1<<20)
		if err != nil {
			t.Fatal(err)
		}
		state.relay = string(relay)
		state.cursor, err = r.Cursor(ctx, site)
		if err != nil {
			t.Fatal(err)
		}
		state.origin, err = r.Position(ctx, site)
		if err != nil {
			t.Fatal(err)
		}
		if err := store.Reader.QueryRowContext(ctx, "SELECT hlc, (SELECT count(*) FROM sync_quarantine), (SELECT count(*) FROM field_clock WHERE deleted), (SELECT count(*) FROM sync_batches) FROM sync_meta WHERE id=1").Scan(&state.hlc, &state.quarantine, &state.tombstones, &state.batches); err != nil {
			t.Fatal(err)
		}
		return state
	}
	native := test()
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	rollback := test()
	if !reflect.DeepEqual(native, rollback) {
		t.Fatalf("native and Go apply differ:\nNative: %#v\nGo: %#v", native, rollback)
	}
	if native.relay != string(wire) || native.cursor != cursor || native.origin != cursor || native.batches != 2 || native.quarantine != 1 || native.tombstones != 1 || native.hlc != 200_000_000_000_000_002 {
		t.Fatalf("unexpected committed replication state: %#v", native)
	}
}
