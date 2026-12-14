package indexdb

import (
	"database/sql"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"

	_ "github.com/ncruces/go-sqlite3/driver"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// Open opens the disposable plain SQLite index; package trees and lockfiles remain authoritative.
func Open(readOnly bool) (_ *sql.DB, result error) {
	path, err := paths.CacheDBPath()
	if err != nil {
		return nil, err
	}
	if info, err := os.Lstat(path); errors.Is(err, os.ErrNotExist) {
		if readOnly {
			return nil, nil
		}
		if err := os.MkdirAll(filepath.Dir(path), 0755); err != nil {
			return nil, err
		}
		file, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_RDWR, 0600)
		if err != nil && !errors.Is(err, os.ErrExist) {
			return nil, err
		}
		if err == nil {
			if err := file.Close(); err != nil {
				return nil, err
			}
		}
	} else if err != nil {
		return nil, err
	} else if !info.Mode().IsRegular() {
		return nil, errors.New("cache database must be a regular file")
	}
	path, err = filepath.Abs(path)
	if err != nil {
		return nil, err
	}
	params := url.Values{"_pragma": {"busy_timeout(5000)"}, "_txlock": {"deferred"}}
	if readOnly {
		params.Set("mode", "ro")
		params.Add("_pragma", "query_only(1)")
	} else {
		params.Set("mode", "rw")
		params.Add("_pragma", "journal_mode(WAL)")
		params.Add("_pragma", "synchronous(NORMAL)")
	}
	db, err := sql.Open("sqlite3", "file:"+url.PathEscape(filepath.ToSlash(path))+"?"+params.Encode())
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	defer func() {
		if result != nil {
			result = errors.Join(result, db.Close())
		}
	}()
	if err := db.Ping(); err != nil {
		return nil, fmt.Errorf("open cache index: %w", err)
	}
	if !readOnly {
		_, err = db.Exec(schema)
		if err != nil {
			return nil, fmt.Errorf("initialize cache index: %w", err)
		}
	}
	return db, nil
}
