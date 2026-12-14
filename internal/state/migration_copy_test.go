package state

import (
	"errors"
	"io"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/sqlite"
)

// AGENTPACK_MIGRATION_SNAPSHOT must name a standalone SQLite backup from before
// the cutover. The production opener only sees a private temporary copy.
func TestMigrationCopyQuickCheck(t *testing.T) {
	snapshot := os.Getenv("AGENTPACK_MIGRATION_SNAPSHOT")
	if snapshot == "" {
		t.Skip("set AGENTPACK_MIGRATION_SNAPSHOT to a standalone pre-cutover SQLite backup")
	}
	source, err := os.Open(snapshot)
	if err != nil {
		t.Fatal(err)
	}
	defer source.Close()
	home := t.TempDir()
	path := filepath.Join(home, "state.db")
	copyFile, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		t.Fatal(err)
	}
	size, copyErr := io.Copy(copyFile, source)
	if err := errors.Join(copyErr, copyFile.Close()); err != nil {
		t.Fatal(err)
	}
	before, err := sqlite.OpenPlain(path, sqlite.PlainOptions{ReadOnly: true})
	if err != nil {
		t.Fatal(err)
	}
	var version int
	err = before.QueryRowContext(t.Context(), "SELECT version FROM schema_meta").Scan(&version)
	if err := errors.Join(err, before.Close()); err != nil {
		t.Fatal(err)
	}
	if version >= originLogSchema {
		t.Fatalf("snapshot is already at schema %d, want pre-cutover schema", version)
	}
	started := time.Now()
	store, err := Open(home)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := store.Close(); err != nil {
			t.Error(err)
		}
	})
	t.Logf("migrated %d bytes from schema %d in %s", size, version, time.Since(started))
	started = time.Now()
	var check string
	if err := store.Reader.QueryRowContext(t.Context(), "PRAGMA quick_check").Scan(&check); err != nil || check != "ok" {
		t.Fatalf("quick_check = %q, err = %v", check, err)
	}
	t.Logf("quick_check passed in %s", time.Since(started))
}
