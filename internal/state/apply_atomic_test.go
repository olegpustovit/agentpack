package state

import (
	"bytes"
	"context"
	"database/sql"
	"errors"
	"os"
	"strings"
	"testing"

	"github.com/ncruces/go-sqlite3"
)

func TestApplyPageRollsBackBeforeCursorAndSignal(t *testing.T) {
	if lib := stateDBLibrary(); (lib == nil || !lib.pageFinish) && os.Getenv("AGENTPACK_REQUIRE_DB_PAGE_FINISH") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
		t.Fatal("qualification library lacks native page finalization")
	}
	ctx := t.Context()
	stores := originStores(t, "source", "receiver")
	source, receiver := stores[0], stores[1]
	site, err := source.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	const future = int64(200_000_000_000_000_000)
	executeSQL(t, receiver, "UPDATE sync_meta SET hlc=7 WHERE id=1")
	executeSQL(t, receiver, `PRAGMA foreign_keys=ON;
		CREATE TABLE test_page_parent(id INTEGER PRIMARY KEY);
		CREATE TABLE test_page_child(parent INTEGER REFERENCES test_page_parent DEFERRABLE INITIALLY DEFERRED)`)
	executeSQL(t, source, "UPDATE sync_meta SET hlc=? WHERE id=1", future)
	executeSQL(t, source, "INSERT INTO mesh_settings VALUES ('atomic','remote')")
	page, next, err := source.Replicator().Changes(ctx, 0, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	page = append(page, Change{Table: "invalid", DBVersion: next})
	page = append(page, page[len(page)-1], Change{Table: "mesh_settings", Column: "value", DBVersion: next})

	r := receiver.Replicator()
	const captureReset = "BEFORE UPDATE OF applying ON sync_meta WHEN OLD.applying=1 AND NEW.applying=0 AND EXISTS(SELECT 1 FROM sync_source_cursors)"
	for _, fault := range []struct {
		name, trigger, body string
		code                sqlite3.ExtendedErrorCode
	}{
		{"capture entry", "BEFORE UPDATE OF applying ON sync_meta WHEN OLD.applying=0 AND NEW.applying=1",
			"INSERT INTO test_page_child VALUES (NULL); SELECT RAISE(FAIL,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"batch HLC", "BEFORE UPDATE OF hlc ON sync_meta WHEN EXISTS(SELECT 1 FROM mesh_settings WHERE key='atomic')",
			"SELECT RAISE(ABORT,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"quarantine", "BEFORE INSERT ON sync_quarantine WHEN (SELECT count(*) FROM sync_log)>0",
			"SELECT RAISE(ABORT,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"cursor", "BEFORE INSERT ON sync_source_cursors WHEN (SELECT count(*) FROM sync_quarantine)=2",
			"SELECT RAISE(ABORT,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"sqlite rollback", captureReset, "SELECT RAISE(ROLLBACK,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"capture reset", captureReset, "SELECT RAISE(ABORT,'page fault')", sqlite3.CONSTRAINT_TRIGGER},
		{"commit", captureReset, "INSERT INTO test_page_child VALUES (1)", sqlite3.CONSTRAINT_FOREIGNKEY},
	} {
		t.Run(fault.name, func(t *testing.T) {
			executeSQL(t, receiver, "CREATE TRIGGER reject_test_finish "+fault.trigger+" BEGIN "+fault.body+"; END")
			defer executeSQL(t, receiver, "DROP TRIGGER reject_test_finish")
			if _, err := r.ApplyPage(ctx, page, site, next); !errors.Is(err, fault.code) {
				t.Fatalf("page error = %v, want %v", err, fault.code)
			}
			var rows, log, batches, quarantine, applying, fields, triggerRows int
			var hlc int64
			if err := receiver.Reader.QueryRowContext(ctx, `SELECT (SELECT count(*) FROM mesh_settings WHERE key='atomic'),
				(SELECT count(*) FROM sync_log), (SELECT count(*) FROM sync_batches), (SELECT count(*) FROM sync_quarantine),
				(SELECT count(*) FROM field_clock), applying, hlc, (SELECT count(*) FROM test_page_child) FROM sync_meta WHERE id=1`).
				Scan(&rows, &log, &batches, &quarantine, &fields, &applying, &hlc, &triggerRows); err != nil {
				t.Fatal(err)
			}
			origin, err := r.Position(ctx, site)
			if err != nil {
				t.Fatal(err)
			}
			cursor, err := r.Cursor(ctx, site)
			if err != nil {
				t.Fatal(err)
			}
			if rows != 0 || log != 0 || batches != 0 || quarantine != 0 || fields != 0 || applying != 0 || hlc != 7 || origin != 0 || cursor != 0 || triggerRows != 0 {
				t.Fatalf("rolled-back state: rows=%d log=%d batches=%d quarantine=%d fields=%d applying=%d HLC=%d origin=%d cursor=%d trigger rows=%d", rows, log, batches, quarantine, fields, applying, hlc, origin, cursor, triggerRows)
			}
			select {
			case <-r.Changed():
				t.Fatal("rolled-back page notified observers")
			default:
			}
		})
	}
	if t.Failed() {
		return
	}

	rejects, err := r.ApplyPage(ctx, page, site, next)
	if err != nil || len(rejects) != 3 || rejects[0] != rejects[1] || rejects[0].Reason == rejects[2].Reason {
		t.Fatalf("retry: rejects=%v err=%v", rejects, err)
	}
	cursor, err := r.Cursor(ctx, site)
	if err != nil || cursor != next {
		t.Fatalf("retry cursor=%d want %d err=%v", cursor, next, err)
	}
	select {
	case <-r.Changed():
		if !r.TakeChanged()["mesh_settings"] {
			t.Fatal("committed page omitted its changed table")
		}
	default:
		t.Fatal("committed page did not notify observers")
	}
	var quarantine int
	if err := receiver.Reader.QueryRow("SELECT count(*) FROM sync_quarantine WHERE peer=? AND version=?", site, next).Scan(&quarantine); err != nil || quarantine != 2 {
		t.Fatalf("retry quarantine count=%d want 2: %v", quarantine, err)
	}
	wire, _, err := source.Replicator().LogPage(ctx, site, 0, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if relay, _, err := r.LogPage(ctx, site, 0, 1<<20); err != nil || !bytes.Equal(wire, relay) {
		t.Fatalf("retry relay changed the wire: got %s want %s: %v", relay, wire, err)
	}
	executeSQL(t, receiver, "UPDATE mesh_settings SET value='local' WHERE key='atomic'")
	var hlc int64
	if err := receiver.Reader.QueryRowContext(ctx, "SELECT hlc FROM sync_meta WHERE id=1").Scan(&hlc); err != nil || hlc != future+2 {
		t.Fatalf("first local write after retry: HLC=%d want %d err=%v", hlc, future+2, err)
	}
}

func TestApplyPageTransactionRequiresFinalization(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.pageTransaction {
		if os.Getenv("AGENTPACK_REQUIRE_DB_PAGE_TX") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native page transaction control")
		}
		t.Skip("native page transaction control unavailable")
	}
	ctx := context.WithValue(t.Context(), dbPageTransactionKey{}, true)
	store := originStore(t, "receiver")
	tx, err := store.DB.BeginTx(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	var applying int
	if err := tx.QueryRowContext(ctx, "SELECT applying FROM sync_meta").Scan(&applying); err != nil || applying != 1 {
		t.Fatalf("capture during page = %d, want 1: %v", applying, err)
	}
	if err := tx.Commit(); err == nil || !strings.Contains(err.Error(), "must be finalized") {
		t.Fatalf("commit without finalization: %v", err)
	}
	canceled, cancel := context.WithCancel(ctx)
	defer cancel()
	tx, err = store.DB.BeginTx(canceled, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	cancel()
	if err := tx.Commit(); !errors.Is(err, context.Canceled) && !errors.Is(err, sql.ErrTxDone) {
		t.Fatalf("canceled page commit: %v", err)
	}
	if err := Transaction(ctx, store.DB, func(tx *sql.Tx) error {
		_, err := tx.ExecContext(withDBOp(ctx, dbApplyFinishPage), "", false, nil, 0)
		return err
	}); err != nil {
		t.Fatalf("retry after canceled transaction: %v", err)
	}
	if err := store.DB.QueryRowContext(ctx, "SELECT applying FROM sync_meta").Scan(&applying); err != nil || applying != 0 {
		t.Fatalf("capture after page = %d, want 0: %v", applying, err)
	}
}

func TestNativeApplyBatchTransaction(t *testing.T) {
	if lib := stateDBLibrary(); lib == nil || !lib.batchTransaction {
		if os.Getenv("AGENTPACK_REQUIRE_DB_BATCH_TX") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks native batch transaction control")
		}
		t.Skip("native batch transaction control unavailable")
	}
	s := originStore(t, "receiver")
	ctx := context.WithValue(t.Context(), dbPageTransactionKey{}, true)
	batch := withDBOp(ctx, dbApplyBatchTx)
	finish := withDBOp(ctx, dbApplyFinishPage)
	if _, err := s.DB.ExecContext(batch, "BEGIN"); err == nil {
		t.Fatal("batch began outside a replication page")
	}
	exec := func(tx *sql.Tx, ctx context.Context, action string, args ...any) {
		t.Helper()
		_, err := tx.ExecContext(ctx, action, args...)
		crewOK(t, err)
	}
	err := Transaction(ctx, s.DB, func(tx *sql.Tx) error {
		exec(tx, batch, "BEGIN")
		exec(tx, ctx, "INSERT INTO mesh_settings VALUES ('kept','value')")
		if _, err := tx.ExecContext(batch, "BEGIN"); err == nil {
			t.Fatal("nested batch began")
		}
		if _, err := tx.ExecContext(finish, "", false, nil, 0); err == nil || !strings.Contains(err.Error(), "closed batch") {
			t.Fatalf("page finalization with an open batch: %v", err)
		}
		if _, err := tx.ExecContext(batch, "RELEASE", -1); err == nil {
			t.Fatal("batch accepted a negative HLC")
		}
		exec(tx, batch, "RELEASE", 9)
		exec(tx, batch, "BEGIN")
		exec(tx, ctx, "INSERT INTO mesh_settings VALUES ('discarded','value')")
		exec(tx, ctx, "UPDATE sync_meta SET hlc=12 WHERE id=1")
		exec(tx, batch, "ROLLBACK")
		exec(tx, finish, "", false, nil, 0)
		if _, err := tx.ExecContext(batch, "BEGIN"); err == nil {
			t.Fatal("batch began after page finalization")
		}
		return nil
	})
	crewOK(t, err)
	var key string
	var rows, applying, hlc int
	crewOK(t, s.Reader.QueryRow("SELECT key, count(*), applying, hlc FROM mesh_settings, sync_meta").Scan(&key, &rows, &applying, &hlc))
	if key != "kept" || rows != 1 || applying != 0 || hlc != 9 {
		t.Fatalf("key=%q rows=%d applying=%d HLC=%d", key, rows, applying, hlc)
	}
}

func TestNativeApplyPathUsesTypedDatabaseOperations(t *testing.T) {
	lib := stateDBLibrary()
	if lib == nil || !lib.nativeReplication("") {
		if os.Getenv("AGENTPACK_REQUIRE_DB_TYPED_APPLY_PATH") == "1" && os.Getenv("AGENTPACK_IMPL_DB") != "go" {
			t.Fatal("qualification library lacks the full native replication capability set")
		}
		t.Skip("full native replication capabilities unavailable")
	}
	if os.Getenv("AGENTPACK_IMPL_DB_APPLY") != "" || os.Getenv("AGENTPACK_IMPL_DB_CAPTURE") != "" {
		t.Skip("default admission requires no apply or capture override")
	}
	ctx := t.Context()
	source, receiver := originStore(t, "source"), originStore(t, "receiver")
	executeSQL(t, source, "INSERT INTO mesh_settings VALUES ('typed-apply','remote')")
	site, err := source.SiteID(ctx)
	crewOK(t, err)
	page, next, err := source.Replicator().Changes(ctx, 0, nil, 1<<20)
	crewOK(t, err)
	if len(page) == 0 || next < 1 {
		t.Fatal("source emitted no changes")
	}

	// Observe both pools at the ABI boundary, after connection setup.
	var operations map[uint32]int
	checked := *lib
	checked.call = func(h uintptr, op uint32, in *dbBuffer, nin uintptr, out *dbBuffer, nout uintptr) int32 {
		if operations != nil {
			operations[op]++
			switch op {
			case 2, dbExec, dbPrepare:
				return -1
			}
		}
		return lib.call(h, op, in, nin, out, nout)
	}
	for _, pool := range []**sql.DB{&receiver.DB, &receiver.Reader} {
		original := *pool
		connector := original.Driver().(dbConnector)
		connector.lib = &checked
		*pool = sql.OpenDB(connector)
		(*pool).SetMaxOpenConns(1)
		crewOK(t, (*pool).PingContext(ctx))
		crewOK(t, original.Close())
	}
	conn, err := receiver.DB.Conn(ctx)
	crewOK(t, err)
	crewOK(t, func() error {
		defer conn.Close()
		if _, err := conn.ExecContext(ctx, "BEGIN IMMEDIATE"); err != nil {
			return err
		}
		defer conn.ExecContext(ctx, "ROLLBACK")
		operations = make(map[uint32]int)
		defer func() { operations = nil }()
		if err := installCapture(ctx, conn, receiver.fields); err != nil {
			return err
		}
		if operations[dbInstallCapture] != 1 || operations[dbExec]+operations[dbPrepare] != 0 {
			t.Fatalf("default capture installation ABI op counts: %v", operations)
		}
		return nil
	}())
	apply := func(probes, pageActions int, run func() error) error {
		t.Helper()
		operations = make(map[uint32]int)
		defer func() { operations = nil }()
		err := run()
		if operations[2]+operations[dbExec]+operations[dbPrepare] != 0 {
			t.Fatalf("apply used raw SQL (ABI op counts %v): %v", operations, err)
		}
		if operations[dbReadEmptyOriginPage] != probes || operations[dbApplyPageTx] != pageActions {
			t.Fatalf("apply ABI op counts %v, want %d probes and %d page actions: %v", operations, probes, pageActions, err)
		}
		return err
	}
	r := receiver.Replicator()
	empty := func(next int64) func() error {
		return func() error { _, err := r.ApplyLog(ctx, nil, site, next); return err }
	}
	receiver.site.Store(nil)
	crewOK(t, apply(1, 0, empty(0)))
	executeSQL(t, receiver, `CREATE TRIGGER reject_position BEFORE INSERT ON peer_positions
		BEGIN SELECT RAISE(ABORT,'empty page rollback fault'); END`)
	if err := apply(1, 2, empty(next)); err == nil || !strings.Contains(err.Error(), "empty page rollback fault") {
		t.Fatalf("empty apply did not return the rollback fault: %v", err)
	}
	executeSQL(t, receiver, "DROP TRIGGER reject_position")
	if pos, err := r.Position(ctx, site); pos != 0 || err != nil {
		t.Fatalf("empty rollback advanced position to %d: %v", pos, err)
	}
	crewOK(t, apply(1, 2, empty(next)))
	crewOK(t, apply(1, 0, empty(next)))

	executeSQL(t, receiver, `CREATE TRIGGER reject_hlc BEFORE UPDATE OF hlc ON sync_meta
		WHEN EXISTS(SELECT 1 FROM mesh_settings WHERE key='typed-apply')
		BEGIN SELECT RAISE(ABORT,'typed apply rollback fault'); END`)
	untracked := func() error { return r.Apply(ctx, page) }
	if err := apply(0, 2, untracked); err == nil || !strings.Contains(err.Error(), "typed apply rollback fault") {
		t.Fatalf("untracked apply did not return the rollback fault: %v", err)
	}
	var dirty int
	crewOK(t, receiver.Reader.QueryRow(`SELECT applying + (SELECT count(*) FROM mesh_settings)
		+ (SELECT count(*) FROM sync_log) + (SELECT count(*) FROM sync_batches)
		+ (SELECT count(*) FROM field_clock) + (SELECT count(*) FROM sync_source_cursors) FROM sync_meta`).Scan(&dirty))
	if dirty != 0 || len(r.TakeChanged()) != 0 {
		t.Fatalf("rollback left %d database changes or notified observers", dirty)
	}
	executeSQL(t, receiver, "DROP TRIGGER reject_hlc")
	crewOK(t, apply(0, 2, untracked))
	want, _, err := source.Replicator().LogPage(ctx, site, 0, 1<<20)
	crewOK(t, err)
	got, _, err := r.LogPage(ctx, site, 0, 1<<20)
	crewOK(t, err)
	if !bytes.Equal(want, got) {
		t.Fatal("untracked retry changed the relay bytes")
	}
	position, err := r.Position(ctx, site)
	crewOK(t, err)
	if position != next {
		t.Fatalf("origin position = %d, want %d", position, next)
	}

	// An up-to-date origin still opens a writer page if deferred work exists.
	executeSQL(t, receiver, "INSERT INTO sync_deferred(peer,version,sessions,changes) VALUES (?,?,'[]','[]')", site, page[0].OriginSeq)
	crewOK(t, apply(1, 2, empty(next)))
	crewOK(t, apply(1, 0, empty(next)))
}

func TestFinishApplyPageCursorModes(t *testing.T) {
	ctx := t.Context()
	store := originStore(t, "receiver")
	r := store.Replicator()
	local, err := store.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if driver, ok := store.DB.Driver().(dbConnector); ok && driver.lib.pageFinish {
		op := withDBOp(ctx, dbApplyFinishPage)
		if _, err := store.DB.ExecContext(op, "", false, local, 1); err == nil || !strings.Contains(err.Error(), "requires a transaction") {
			t.Fatalf("page finalization outside transaction: %v", err)
		}
		if err := Transaction(ctx, store.DB, func(tx *sql.Tx) error {
			if _, err := tx.ExecContext(op, "", 2, local, 1); err == nil || !strings.Contains(err.Error(), "invalid page cursor mode") {
				return errors.New("page finalization accepted an invalid cursor mode")
			}
			if _, err := tx.ExecContext(op, "", true, local, 1, 1); err == nil || !strings.Contains(err.Error(), "invalid page finalization arguments") {
				return errors.New("page finalization accepted an unpaired rejection version")
			}
			return nil
		}); err != nil {
			t.Fatal(err)
		}
	}
	remote := bytes.Clone(local)
	remote[0] ^= 1
	for _, request := range []struct {
		site        []byte
		next        int64
		origin      bool
		pos, cursor int64
	}{
		{remote, 7, true, 7, 0},
		{remote, 6, true, 7, 0},
		{remote, 4, false, 7, 4},
		{remote, 3, false, 7, 4},
		{local, 5, true, 0, 5},
	} {
		apply := r.ApplyPage
		if request.origin {
			apply = r.ApplyLog
		}
		if rejected, err := apply(ctx, nil, request.site, request.next); err != nil || len(rejected) != 0 {
			t.Fatalf("empty page at %d: rejected=%v err=%v", request.next, rejected, err)
		}
		position, err := r.Position(ctx, request.site)
		if err != nil || position != request.pos {
			t.Fatalf("origin position = %d, want %d: %v", position, request.pos, err)
		}
		cursor, err := r.Cursor(ctx, request.site)
		if err != nil || cursor != request.cursor {
			t.Fatalf("source cursor = %d, want %d: %v", cursor, request.cursor, err)
		}
	}
	if _, err := r.ApplyLog(ctx, nil, nil, 1); !errors.Is(err, sqlite3.CONSTRAINT) {
		t.Fatalf("missing origin did not report a constraint: %v", err)
	}
	if err := r.Apply(ctx, []Change{{Table: "invalid", DBVersion: 1}}); err != nil {
		t.Fatalf("apply without a source: %v", err)
	}
	var quarantine, cursorCount, applying int
	if err := store.Reader.QueryRow("SELECT (SELECT count(*) FROM sync_quarantine), (SELECT count(*) FROM sync_source_cursors), applying FROM sync_meta").Scan(&quarantine, &cursorCount, &applying); err != nil || quarantine != 0 || cursorCount != 2 || applying != 0 {
		t.Fatalf("apply without a source left quarantine=%d cursors=%d applying=%d: %v", quarantine, cursorCount, applying, err)
	}
}
