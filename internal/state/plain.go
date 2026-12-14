package state

import (
	"database/sql"
	"fmt"
	"os"
	"path/filepath"

	"github.com/olegpustovit/agentpack/internal/sqlite"
)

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
	return sqlite.OpenPlain(path, sqlite.PlainOptions{ReadOnly: true})
}
