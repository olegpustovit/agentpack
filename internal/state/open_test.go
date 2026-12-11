package state

import (
	"context"
	"database/sql"
	"errors"

	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"testing"
	"time"
)

func TestOpenReopenAndDurability(t *testing.T) {
	name := "space #& ü"
	if runtime.GOOS != "windows" {
		name += "?"
	}
	home := filepath.Join(t.TempDir(), name)
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if store != nil {
			if err := store.Close(); err != nil {
				t.Error(err)
			}
		}
	})
	for _, db := range []*sql.DB{store.DB, store.Reader} {
		for pragma, want := range map[string]string{"journal_mode": "wal", "synchronous": "2", "busy_timeout": strconv.FormatInt(BusyTimeout.Milliseconds(), 10)} {
			var got string
			if err := db.QueryRow("PRAGMA " + pragma).Scan(&got); err != nil {
				t.Fatal(err)
			}
			if got != want {
				t.Errorf("%s = %s, want %s", pragma, got, want)
			}
		}
	}
	if _, err := store.DB.Exec("CREATE TABLE marker (body TEXT); INSERT INTO marker VALUES ('persisted')"); err != nil {
		t.Fatal(err)
	}
	var body string
	if err := store.Reader.QueryRow("SELECT body FROM marker").Scan(&body); err != nil || body != "persisted" {
		t.Fatalf("reader: %q %v", body, err)
	}
	tx, err := store.DB.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if _, err := tx.Exec("INSERT INTO marker VALUES ('uncommitted')"); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 500*time.Millisecond)
	defer cancel()
	var count int
	if err := store.Reader.QueryRowContext(ctx, "SELECT count(*) FROM marker").Scan(&count); err != nil || count != 1 {
		t.Fatalf("reader blocked or saw an uncommitted write: count=%d err=%v", count, err)
	}
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Reader.Exec("INSERT INTO marker VALUES ('forbidden')"); err == nil {
		t.Fatal("reader pool allowed a write")
	}
	if runtime.GOOS != "windows" {
		for _, name := range []string{"state.db", "state.db-wal", "state.db-shm"} {
			info, err := os.Stat(filepath.Join(home, name))
			if err != nil {
				t.Fatal(err)
			}
			if info.Mode().Perm() != 0600 {
				t.Errorf("%s mode = %o", name, info.Mode().Perm())
			}
		}
	}
	if err := store.Close(); err != nil {
		t.Fatal(err)
	}
	store = nil
	store, err = Open(home)
	if err != nil {
		t.Fatal(err)
	}
	if err := store.Reader.QueryRow("SELECT body FROM marker").Scan(&body); err != nil || body != "persisted" {
		t.Fatalf("reopen lost data: %q %v", body, err)
	}
	store.Reader.SetMaxIdleConns(0)
	for range 4 {
		var count int
		if err := store.Reader.QueryRow("SELECT count(*) FROM sync_log").Scan(&count); err != nil {
			t.Fatal(err)
		}
	}
	if got := store.Reader.Stats().OpenConnections; got != 0 {
		t.Errorf("retired read connections still open: %d", got)
	}
}

func TestTwoStoresWriteWithoutLockErrors(t *testing.T) {
	home := t.TempDir()
	a, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer a.Close()
	b, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer b.Close()
	if _, err := a.DB.Exec("CREATE TABLE writes (owner INTEGER, seq INTEGER, PRIMARY KEY(owner,seq))"); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 2)
	for owner, store := range []*Store{a, b} {
		go func() {
			for seq := range 30 {
				if _, err := store.DB.Exec("INSERT INTO writes VALUES (?,?)", owner, seq); err != nil {
					done <- err
					return
				}
			}
			done <- nil
		}()
	}
	for range 2 {
		if err := <-done; err != nil {
			t.Fatal(err)
		}
	}
	var count int
	if err := a.Reader.QueryRow("SELECT count(*) FROM writes").Scan(&count); err != nil {
		t.Fatal(err)
	}
	if count != 60 {
		t.Fatalf("lost writes: %d", count)
	}
}

func TestOpenRejectsDatabaseSymlink(t *testing.T) {
	home := t.TempDir()
	target := filepath.Join(t.TempDir(), "untouched")
	if err := os.WriteFile(target, []byte("keep"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(target, filepath.Join(home, "state.db")); err != nil {
		t.Skip("symlinks unavailable", err)
	}
	if store, err := Open(home); err == nil {
		store.Close()
		t.Fatal("followed state database symlink")
	}
	got, err := os.ReadFile(target)
	if err != nil || string(got) != "keep" {
		t.Fatalf("symlink target changed: %q %v", got, err)
	}
}

func TestTransactionCommitsAndRollsBack(t *testing.T) {
	store, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	if _, err := store.DB.Exec("CREATE TABLE tx_test (body TEXT)"); err != nil {
		t.Fatal(err)
	}
	failure := errors.New("abort transaction")
	for _, fail := range []bool{false, true} {
		err := Transaction(context.Background(), store.DB, func(tx *sql.Tx) error {
			if _, err := tx.Exec("INSERT INTO tx_test VALUES ('value')"); err != nil {
				return err
			}
			if fail {
				return failure
			}
			return nil
		})
		if fail && !errors.Is(err, failure) || !fail && err != nil {
			t.Fatal(err)
		}
	}
	var count int
	if err := store.Reader.QueryRow("SELECT count(*) FROM tx_test").Scan(&count); err != nil || count != 1 {
		t.Fatalf("transaction count=%d err=%v", count, err)
	}
}

func TestReopeningACurrentStoreTakesNoWriteLock(t *testing.T) {
	home := t.TempDir()
	first, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer first.Close()
	tx, err := first.DB.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if _, err := tx.Exec("UPDATE schema_meta SET version=version"); err != nil {
		t.Fatal(err)
	}
	started := time.Now()
	second, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer second.Close()
	// A reopen that needed the write lock would wait out BusyTimeout (30 s); opening itself takes over a second under -race.
	if elapsed := time.Since(started); elapsed > BusyTimeout/3 {
		t.Fatalf("reopen waited %s for another writer", elapsed)
	}
}

func TestOpenCurrentDatabaseDuringWorkerWrite(t *testing.T) {
	home := t.TempDir()
	worker, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer worker.Close()
	if _, err := worker.DB.Exec("INSERT INTO sessions(id,name) VALUES ('committed','committed')"); err != nil {
		t.Fatal(err)
	}
	version, err := worker.DBVersion(t.Context())
	if err != nil || version <= 0 {
		t.Fatalf("committed version = %d, %v", version, err)
	}
	if err := worker.Replicator().NoteServed(version); err != nil {
		t.Fatal(err)
	}
	tx, err := worker.DB.BeginTx(t.Context(), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	if _, err := tx.Exec("INSERT INTO sessions(id,name) VALUES ('pending','pending')"); err != nil {
		t.Fatal(err)
	}

	gateway, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer gateway.Close()
	var count int
	if err := gateway.Reader.QueryRow("SELECT count(*) FROM sessions").Scan(&count); err != nil || count != 1 {
		t.Fatalf("sessions in committed snapshot = %d, %v", count, err)
	}
}
