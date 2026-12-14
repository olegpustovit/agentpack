package state

import (
	"context"
	"database/sql"
	"errors"
	"os"
	"testing"
	"time"

	"github.com/ncruces/go-sqlite3"
)

func TestStatePoolsUseSelectedBackend(t *testing.T) {
	home := t.TempDir()
	if _, err := OpenReadOnly(home); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("missing state: %v", err)
	}
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	probe, err := OpenReadOnly(home)
	if err != nil {
		t.Fatal(err)
	}
	defer probe.Close()
	native := stateDBLibrary() != nil
	if os.Getenv("AGENTPACK_LIB_DB") != "" && os.Getenv("AGENTPACK_IMPL_DB") != "go" && !native {
		t.Fatal("requested native runtime library did not load")
	}
	for name, db := range map[string]*sql.DB{"writer": store.DB, "reader": store.Reader, "replication": store.replicationReads, "probe": probe} {
		t.Run(name, func(t *testing.T) {
			conn, err := db.Conn(t.Context())
			if err != nil {
				t.Fatal(err)
			}
			defer conn.Close()
			if err := conn.Raw(func(raw any) error {
				if _, ok := raw.(*dbConn); ok != native {
					t.Errorf("got %T, want native=%t", raw, native)
				}
				return nil
			}); err != nil {
				t.Fatal(err)
			}
		})
	}
	tx, err := store.Reader.BeginTx(t.Context(), &sql.TxOptions{ReadOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if _, err := store.Reader.Exec("CREATE TABLE write_after_reader_transaction (n)"); !errors.Is(err, sqlite3.READONLY) {
		t.Fatalf("reader lost query_only after rollback: %v", err)
	}
}

func TestStateCanceledBusyWriterReleasesConnection(t *testing.T) {
	home := t.TempDir()
	first, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer first.Close()
	second, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer second.Close()
	tx, err := first.DB.Begin()
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback()
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Millisecond)
	defer cancel()
	done := make(chan error, 1)
	go func() {
		done <- Transaction(ctx, second.DB, func(*sql.Tx) error { return errors.New("unexpected write lock") })
	}()
	select {
	case err := <-done:
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("blocked writer: %v", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("blocked writer did not honor cancellation")
	}
	if err := tx.Rollback(); err != nil {
		t.Fatal(err)
	}
	if err := Transaction(t.Context(), second.DB, func(tx *sql.Tx) error {
		_, err := tx.Exec("CREATE TABLE recovered_writer (n)")
		return err
	}); err != nil {
		t.Fatal(err)
	}
}
