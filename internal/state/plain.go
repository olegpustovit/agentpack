package state

import (
	"database/sql"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
)

// PlainOptions selects how OpenPlain opens a non-replicated SQLite file.
type PlainOptions struct {
	ReadOnly bool
	// Durable syncs every commit (FULL) and takes the write lock at BEGIN; otherwise NORMAL.
	Durable bool
}

// OpenPlain opens a plain SQLite database (archive, diagnostics) on one
// connection. Callers validate the file first.
func OpenPlain(path string, opts PlainOptions) (*sql.DB, error) {
	path, err := filepath.Abs(path)
	if err != nil {
		return nil, err
	}
	params := url.Values{"_pragma": {"busy_timeout(5000)"}, "_txlock": {"deferred"}}
	if opts.ReadOnly {
		params.Set("mode", "ro")
		params.Add("_pragma", "query_only(1)")
	} else {
		params.Set("mode", "rw")
		params.Add("_pragma", "journal_mode(WAL)")
		if opts.Durable {
			params.Add("_pragma", "synchronous(FULL)")
			params.Set("_txlock", "immediate")
		} else {
			params.Add("_pragma", "synchronous(NORMAL)")
		}
	}
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?"+params.Encode())
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	return db, nil
}

// OpenReadOnly reads committed state without creating or migrating the database.
func OpenReadOnly(home string) (*sql.DB, error) {
	path, err := filepath.Abs(filepath.Join(home, "state.db"))
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("state database must be a regular file: %s", path)
	}
	if lib := stateDBLibrary(); lib != nil {
		db := sql.OpenDB(dbConnector{lib: lib, path: path, pragmas: []string{"busy_timeout(5000)", "query_only(1)"}, readOnly: true})
		db.SetMaxOpenConns(1)
		return db, nil
	}
	return OpenPlain(path, PlainOptions{ReadOnly: true})
}
