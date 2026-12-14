package sqlite

import (
	"os"
	"path/filepath"
	"testing"
)

func TestOpenPlainExistingFile(t *testing.T) {
	path := filepath.Join(t.TempDir(), "existing.db")
	for _, options := range []PlainOptions{{ReadOnly: true}, {Durable: true}, {}} {
		db, err := OpenPlain(path, options)
		if err != nil {
			t.Fatal(err)
		}
		if err := db.PingContext(t.Context()); err == nil {
			t.Errorf("opened missing file with %+v", options)
		}
		db.Close()
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("open touched missing file: %v", err)
		}
	}
	if err := os.WriteFile(path, nil, 0600); err != nil {
		t.Fatal(err)
	}
	db, err := OpenPlain(path, PlainOptions{Durable: true})
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	if _, err := db.ExecContext(t.Context(), "CREATE TABLE fixture (value INTEGER)"); err != nil {
		t.Fatal(err)
	}
	var journal string
	if err := db.QueryRowContext(t.Context(), "PRAGMA journal_mode").Scan(&journal); err != nil || journal != "wal" {
		t.Fatalf("journal_mode = %q, %v", journal, err)
	}
	var synchronous int
	if err := db.QueryRowContext(t.Context(), "PRAGMA synchronous").Scan(&synchronous); err != nil || synchronous != 2 {
		t.Fatalf("synchronous = %d, %v", synchronous, err)
	}
	reader, err := OpenPlain(path, PlainOptions{ReadOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	var queryOnly int
	if err := reader.QueryRowContext(t.Context(), "PRAGMA query_only").Scan(&queryOnly); err != nil || queryOnly != 1 {
		t.Fatalf("query_only = %d, %v", queryOnly, err)
	}
}
