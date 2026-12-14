package state

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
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

func TestArchiveJournalAcknowledgementAndRollback(t *testing.T) {
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" && os.Getenv("AGENTPACK_LIB_DB") != "" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		if lib := stateDBLibrary(); lib == nil || !lib.archiveJournal {
			t.Fatal("qualification library lacks native archive journal apply")
		}
	}
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	ctx := t.Context()
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
	}
	abort := errors.New("abort archive apply")
	apply := func(key string, want bool, finish error) {
		t.Helper()
		err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
			if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 1); err != nil {
				return err
			}
			inserted, err := s.Replicator().recordArchiveEdit(ctx, tx, key, "{}", "")
			if err != nil {
				return err
			}
			if inserted != want {
				t.Fatalf("journal insert for %q = %t, want %t", key, inserted, want)
			}
			var applying int
			if err := tx.QueryRowContext(ctx, "SELECT applying FROM sync_meta").Scan(&applying); err != nil {
				return err
			}
			if applying != 1 {
				t.Fatalf("capture mode after journal write = %d", applying)
			}
			if _, err := tx.ExecContext(ctx, archiveApplyModeSQL, 0); err != nil {
				return err
			}
			return finish
		})
		if !errors.Is(err, finish) {
			t.Fatalf("archive transaction: %v", err)
		}
	}
	apply("rolled-back", true, abort)
	var count int
	if err := s.Reader.QueryRow("SELECT count(*) FROM sync_log WHERE \"table\"='archive_edits'").Scan(&count); err != nil || count != 0 {
		t.Fatalf("rollback retained %d capture entries: %v", count, err)
	}
	apply("retained", true, nil)
	apply("retained", false, nil)
	executeSQL(t, s, "DELETE FROM archive_edits WHERE id='retained'")
	apply("retained", false, nil)
	executeSQL(t, s, "DELETE FROM field_clock WHERE \"table\"='archive_edits'")
	apply("retained", false, nil)
	if err := s.Reader.QueryRow("SELECT count(*) FROM archive_edits").Scan(&count); err != nil || count != 0 {
		t.Fatalf("retained %d rolled-back or acknowledged journal entries: %v", count, err)
	}
}

func TestCompleteReplayVisibilityRollback(t *testing.T) {
	ctx := t.Context()
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") == "rust" {
		ctx = context.WithValue(ctx, dbApplyKey{}, true)
		if os.Getenv("AGENTPACK_IMPL_DB") != "go" && os.Getenv("AGENTPACK_LIB_DB") != "" {
			if lib := stateDBLibrary(); lib == nil || !lib.completeReplay {
				t.Fatal("qualification library lacks native replay completion")
			}
		}
	}
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	executeSQL(t, s, "INSERT INTO sync_batches(origin,seq) VALUES (zeroblob(16),1)")
	executeSQL(t, s, "INSERT INTO sync_deferred(id,peer,version,sessions,changes) VALUES (1,zeroblob(16),1,'[]','[]')")
	const pk = "event"
	executeSQL(t, s, "INSERT INTO event_clock(pk,hlc,node,origin,version) VALUES (CAST('event' AS BLOB),1,'node',zeroblob(16),1)")
	executeSQL(t, s, "CREATE TRIGGER reject_visibility BEFORE UPDATE OF visibility ON event_clock BEGIN SELECT RAISE(ABORT,'replay visibility fault'); END")
	visible := []receivedChange{
		{Change: Change{Table: "sessions", Column: "title"}},
		{Change: Change{Table: "sessions", Column: "title"}},
		{Change: Change{Table: "conversation_events", Column: "body", PK: []byte(pk)}},
	}
	check := func(deferred, recorded, sequence, visibility int) {
		t.Helper()
		var d, r, v, e int
		err := s.Reader.QueryRow("SELECT (SELECT count(*) FROM sync_deferred), (SELECT count(*) FROM sync_replayed), (SELECT seq FROM sqlite_sequence WHERE name='sync_batches'), (SELECT visibility FROM event_clock)").Scan(&d, &r, &v, &e)
		if err != nil || d != deferred || r != recorded || v != sequence || e != visibility {
			t.Fatalf("replay state deferred=%d recorded=%d sequence=%d visibility=%d: %v", d, r, v, e, err)
		}
	}
	complete := func(visible []receivedChange) error {
		return Transaction(ctx, s.DB, func(tx *sql.Tx) error { return s.Replicator().completeReplay(ctx, tx, 1, visible) })
	}
	if err := complete(visible); err == nil || !strings.Contains(err.Error(), "replay visibility fault") {
		t.Fatalf("expected injected replay failure: %v", err)
	}
	check(1, 0, 1, 0)
	executeSQL(t, s, "DROP TRIGGER reject_visibility")
	if err := complete(visible); err != nil {
		t.Fatal(err)
	}
	check(0, 2, 2, 2)
	executeSQL(t, s, "INSERT INTO sync_deferred(id,peer,version,sessions,changes) VALUES (1,zeroblob(16),1,'[]','[]')")
	if err := complete(nil); err != nil {
		t.Fatal(err)
	}
	check(0, 2, 2, 2)
}
