package state

import (
	"errors"
	"testing"

	"github.com/ncruces/go-sqlite3"
)

func TestApplyPageRollsBackBeforeCursorAndSignal(t *testing.T) {
	ctx := t.Context()
	stores := originStores(t, "source", "receiver")
	source, receiver := stores[0], stores[1]
	site, err := source.SiteID(ctx)
	if err != nil {
		t.Fatal(err)
	}
	const future = int64(200_000_000_000_000_000)
	executeSQL(t, receiver, "UPDATE sync_meta SET hlc=7 WHERE id=1")
	executeSQL(t, source, "UPDATE sync_meta SET hlc=? WHERE id=1", future)
	executeSQL(t, source, "INSERT INTO mesh_settings VALUES ('atomic','remote')")
	page, next, err := source.Replicator().Changes(ctx, 0, nil, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	page = append(page, Change{Table: "invalid", DBVersion: next})

	// This is the last cursor mutation, after applying values, merging HLC,
	// appending the relay log, updating origin position and saving quarantine.
	executeSQL(t, receiver, "CREATE TRIGGER reject_test_cursor BEFORE INSERT ON sync_source_cursors BEGIN SELECT RAISE(ABORT,'cursor fault'); END")
	r := receiver.Replicator()
	if _, err := r.ApplyPage(ctx, page, site, next); !errors.Is(err, sqlite3.CONSTRAINT) {
		t.Fatalf("page error = %v", err)
	}
	var rows, log, batches, quarantine, applying, fields int
	var hlc, origin, cursor int64
	if err := receiver.Reader.QueryRowContext(ctx, "SELECT (SELECT count(*) FROM mesh_settings WHERE key='atomic'), (SELECT count(*) FROM sync_log), (SELECT count(*) FROM sync_batches), (SELECT count(*) FROM sync_quarantine), (SELECT count(*) FROM field_clock), applying, hlc FROM sync_meta WHERE id=1").Scan(&rows, &log, &batches, &quarantine, &fields, &applying, &hlc); err != nil {
		t.Fatal(err)
	}
	origin, err = r.Position(ctx, site)
	if err != nil {
		t.Fatal(err)
	}
	cursor, err = r.Cursor(ctx, site)
	if err != nil {
		t.Fatal(err)
	}
	if rows != 0 || log != 0 || batches != 0 || quarantine != 0 || fields != 0 || applying != 0 || hlc != 7 || origin != 0 || cursor != 0 {
		t.Fatalf("rolled-back state: rows=%d log=%d batches=%d quarantine=%d fields=%d applying=%d HLC=%d origin=%d cursor=%d", rows, log, batches, quarantine, fields, applying, hlc, origin, cursor)
	}
	select {
	case <-r.Changed():
		t.Fatal("rolled-back page notified observers")
	default:
	}

	executeSQL(t, receiver, "DROP TRIGGER reject_test_cursor")
	rejects, err := r.ApplyPage(ctx, page, site, next)
	if err != nil || len(rejects) != 1 {
		t.Fatalf("retry: rejects=%v err=%v", rejects, err)
	}
	cursor, err = r.Cursor(ctx, site)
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
	executeSQL(t, receiver, "UPDATE mesh_settings SET value='local' WHERE key='atomic'")
	if err := receiver.Reader.QueryRowContext(ctx, "SELECT hlc FROM sync_meta WHERE id=1").Scan(&hlc); err != nil || hlc != future+2 {
		t.Fatalf("first local write after retry: HLC=%d want %d err=%v", hlc, future+2, err)
	}
}
