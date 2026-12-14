package state

import (
	"context"
	"database/sql"
	"embed"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"strings"
)

//go:embed migrations/*.sql
var migrationFiles embed.FS

func SchemaVersion() int {
	files, _ := fs.Glob(migrationFiles, "migrations/*.sql")
	return len(files)
}

func migrateNative(ctx context.Context, path string) (used bool, err error) {
	if os.Getenv("AGENTPACK_IMPL_DB") == "go" {
		return false, nil
	}
	lib := processDB()
	if lib == nil {
		return false, nil
	}
	db := sql.OpenDB(dbConnector{lib: lib, path: path})
	db.SetMaxOpenConns(1)
	defer func() { err = errors.Join(err, db.Close()) }()
	openWriter.Lock()
	_, err = db.ExecContext(ctx, "PRAGMA journal_mode(WAL); PRAGMA synchronous(FULL); PRAGMA temp_store(MEMORY); PRAGMA cache_size(-16384)")
	openWriter.Unlock()
	if err != nil {
		return true, fmt.Errorf("configure libap_db state writer: %w", err)
	}
	return true, migrate(ctx, db, migrationFiles)
}

func migrate(ctx context.Context, db *sql.DB, source fs.FS) error {
	files, err := fs.Glob(source, "migrations/*.sql")
	if err != nil {
		return fmt.Errorf("list state migrations: %w", err)
	}
	for i, name := range files {
		if !strings.HasPrefix(name, fmt.Sprintf("migrations/%04d_", i+1)) {
			return fmt.Errorf("state migrations must be contiguous: %s", name)
		}
	}
	conn, err := db.Conn(ctx)
	if err != nil {
		return err
	}
	defer conn.Close()
	// A current database needs no write lock: per-migration checks each take one and stall a streaming worker.
	var current int
	if conn.QueryRowContext(ctx, "SELECT CASE WHEN count(*)=1 THEN max(version) END FROM schema_meta").Scan(&current) == nil && current == len(files) {
		return nil
	}
	contents := make([]string, len(files))
	for i, name := range files {
		data, err := fs.ReadFile(source, name)
		if err != nil {
			return err
		}
		contents[i] = string(data)
	}
	if err := migratePending(ctx, conn, files, contents); err != nil {
		return err
	}
	return nil
}

// migratePending applies every missing migration in one transaction: one sync instead of one per
// migration, so a fresh database opens several times faster, and a failed upgrade leaves the last
// committed version.
func migratePending(ctx context.Context, conn *sql.Conn, files, contents []string) (err error) {
	// Serialise version checks with other gateways/workers before reading the version.
	if _, err = conn.ExecContext(ctx, "BEGIN IMMEDIATE"); err != nil {
		return err
	}
	committed := false
	defer func() {
		if !committed {
			_, rollbackErr := conn.ExecContext(context.Background(), "ROLLBACK")
			err = errors.Join(err, rollbackErr)
		}
	}()
	var exists, current int
	if err = conn.QueryRowContext(ctx, "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='schema_meta'").Scan(&exists); err != nil {
		return err
	}
	if exists != 0 {
		var count, highest int
		if err = conn.QueryRowContext(ctx, "SELECT count(*), coalesce(min(version),0), coalesce(max(version),0) FROM schema_meta").Scan(&count, &current, &highest); err != nil {
			return err
		}
		if count != 1 || current < 1 || current != highest {
			return fmt.Errorf("invalid state schema version")
		}
	}
	latest := len(contents)
	if current > latest {
		return fmt.Errorf("state schema %d requires a newer agentpack (supports %d)", current, latest)
	}
	if current == latest {
		_, err = conn.ExecContext(ctx, "COMMIT")
		committed = err == nil
		return err
	}
	if err := dropLegacyTriggers(ctx, conn); err != nil {
		return err
	}
	for version := current + 1; version <= latest; version++ {
		if _, err := conn.ExecContext(ctx, contents[version-1]); err != nil {
			return fmt.Errorf("state migration %s: %w", files[version-1], err)
		}
	}
	if latest >= originLogSchema {
		fields, err := loadFields(ctx, conn, latest)
		if err != nil {
			return err
		}
		if current < originLogSchema {
			if err := cutover(ctx, conn, fields); err != nil {
				return fmt.Errorf("migrate replication log: %w", err)
			}
		}
		if err := installCapture(ctx, conn, fields); err != nil {
			return err
		}
		if current < 67 && latest >= 67 {
			// Capture the backfill for replay, but order the field by account creation.
			if _, err := conn.ExecContext(ctx, `UPDATE users SET incarnation='legacy:'||hex(json_array(email,created_at))
			WHERE incarnation='' AND EXISTS(SELECT 1 FROM field_clock WHERE "table"='users' AND "column"='-row'
			 AND pk=CAST(json_array(users.email) AS BLOB));
			UPDATE field_clock AS incarnation SET (hlc,node)=(creation.hlc,creation.node)
			FROM field_clock AS creation
			WHERE incarnation."table"='users' AND incarnation."column"='incarnation'
			 AND creation."table"='users' AND creation."column"='-row' AND creation.pk=incarnation.pk;`); err != nil {
				return fmt.Errorf("backfill account incarnations: %w", err)
			}
		}
	}
	if current == 0 {
		_, err = conn.ExecContext(ctx, "INSERT INTO schema_meta(version) VALUES (?)", latest)
	} else {
		_, err = conn.ExecContext(ctx, "UPDATE schema_meta SET version = ?", latest)
	}
	if err != nil {
		return err
	}
	if _, err = conn.ExecContext(ctx, "COMMIT"); err != nil {
		return err
	}
	committed = true
	return nil
}

// ReplicationVersion is the mesh wire version: peers exchange changes only when their replicated
// tables and handoff semantics match. Local-only migrations do not split the mesh.
// TestReplicationVersionIsPinned recomputes it from the migrations; update it with every replicated column change.
const ReplicationVersion = 1355446320 // pinned by TestReplicationVersionIsPinned

const (
	originLogSchema = 59
	crewSchema      = 68
)
