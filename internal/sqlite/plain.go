// Package sqlite opens existing SQLite files with plain connection settings.
package sqlite

import (
	"database/sql"
	"net/url"
	"path/filepath"

	_ "github.com/ncruces/go-sqlite3/driver"
)

// PlainOptions selects how OpenPlain opens a non-replicated SQLite file.
type PlainOptions struct {
	ReadOnly bool
	// Durable syncs every commit (FULL) and takes the write lock at BEGIN; otherwise NORMAL.
	Durable bool
}

// OpenPlain opens an existing SQLite file on one connection. Callers validate the file first.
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
