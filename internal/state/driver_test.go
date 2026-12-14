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
	t.Setenv("AGENTPACK_IMPL_DB_APPLY", "rust")
	for _, writer := range []struct {
		name string
		run  func(context.Context) error
	}{
		{"generic", func(ctx context.Context) error {
			return Transaction(ctx, second.DB, func(*sql.Tx) error { return errors.New("unexpected write lock") })
		}},
		{"replication page", func(ctx context.Context) error {
			_, err := second.Replicator().ApplyPage(ctx, nil, nil, 0)
			return err
		}},
	} {
		t.Run(writer.name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 30*time.Millisecond)
			defer cancel()
			done := make(chan error, 1)
			go func() { done <- writer.run(ctx) }()
			select {
			case err := <-done:
				if !errors.Is(err, context.DeadlineExceeded) {
					t.Fatalf("blocked writer: %v", err)
				}
			case <-time.After(3 * time.Second):
				t.Fatal("blocked writer did not honor cancellation")
			}
		})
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
	if _, err := second.Replicator().ApplyPage(t.Context(), nil, nil, 0); err != nil {
		t.Fatalf("retry page after releasing writer: %v", err)
	}
}

func TestStateRollbackReopensNativeDatabase(t *testing.T) {
	if stateDBLibrary() == nil {
		t.Skip("native runtime library unavailable")
	}
	home := t.TempDir()
	write := func(id string) {
		t.Helper()
		store, err := Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		if _, err := store.DB.Exec("INSERT INTO sessions(id,name) VALUES (?,?)", id, id); err != nil {
			t.Fatal(err)
		}
	}
	write("native")
	original := os.Getenv("AGENTPACK_IMPL_DB")
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	write("go")
	t.Setenv("AGENTPACK_IMPL_DB", original)
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	for _, id := range []string{"native", "go"} {
		var name string
		if err := store.Reader.QueryRow("SELECT name FROM sessions WHERE id=?", id).Scan(&name); err != nil || name != id {
			t.Fatalf("session %q: name=%q err=%v", id, name, err)
		}
	}
}
