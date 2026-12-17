package state

import (
	"context"
	"database/sql"
	"embed"
	"encoding/binary"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"strings"
)

//go:embed migrations/*.sql
var migrationFiles embed.FS

var schemaVersion = func() int {
	files, _ := fs.Glob(migrationFiles, "migrations/*.sql")
	return len(files)
}()

func SchemaVersion() int { return schemaVersion }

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
	if conn.QueryRowContext(withDBOp(ctx, dbReadSchema), "SELECT CASE WHEN count(*)=1 THEN max(version) END FROM schema_meta").Scan(&current) == nil && current == len(files) {
		return nil
	}
	contents := make([][]byte, len(files))
	for i, name := range files {
		data, err := fs.ReadFile(source, name)
		if err != nil {
			return err
		}
		contents[i] = data
	}
	if err := migratePending(ctx, conn, files, contents); err != nil {
		return err
	}
	return nil
}

// migratePending applies every missing migration in one transaction: one sync instead of one per
// migration, so a fresh database opens several times faster, and a failed upgrade leaves the last
// committed version.
func migratePending(ctx context.Context, conn *sql.Conn, files []string, contents [][]byte) (err error) {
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
	if err := runMigrationScripts(ctx, conn, current, files[current:], contents[current:]); err != nil {
		return err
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
			if err := runMigrationPolicy(ctx, conn, []schemaScript{{"backfill account incarnations", []byte(backfillAccountIncarnationsSQL)}}); err != nil {
				return err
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

const backfillAccountIncarnationsSQL = `UPDATE users SET incarnation='legacy:'||hex(json_array(email,created_at))
			WHERE incarnation='' AND EXISTS(SELECT 1 FROM field_clock WHERE "table"='users' AND "column"='-row'
			 AND pk=CAST(json_array(users.email) AS BLOB));
			UPDATE field_clock AS incarnation SET (hlc,node)=(creation.hlc,creation.node)
			FROM field_clock AS creation
			WHERE incarnation."table"='users' AND incarnation."column"='incarnation'
			 AND creation."table"='users' AND creation."column"='-row' AND creation.pk=incarnation.pk;`

type schemaScript struct {
	name string
	sql  []byte
}

// Keep one SQL source for both implementations. Rust runs the scripts on the
// leased connection, leaving the enclosing transaction and policy with the caller.
func runMigrationScripts(ctx context.Context, conn *sql.Conn, current int, files []string, contents [][]byte) error {
	scripts := make([]schemaScript, len(files))
	for i, name := range files {
		scripts[i] = schemaScript{name, contents[i]}
	}
	header := binary.LittleEndian.AppendUint32(nil, uint32(current))
	if native, err := runNativeSchemaScripts(ctx, conn, dbMigrate, header, scripts); err != nil || native {
		return err
	}
	for _, script := range scripts {
		if _, err := conn.ExecContext(ctx, string(script.sql)); err != nil {
			return fmt.Errorf("state migration %s: %w", script.name, err)
		}
	}
	return nil
}

func runNativeSchemaScripts(ctx context.Context, conn *sql.Conn, op uint32, header []byte, scripts []schemaScript) (bool, error) {
	native := false
	err := conn.Raw(func(driverConn any) error {
		db, ok := driverConn.(*dbConn)
		if !ok || (op == dbMigrate && !db.lib.migrationRange) || (op == dbMigrationPolicy && !db.lib.migrationPolicy) {
			return nil
		}
		if op == dbInstallCapture && (!db.lib.captureInstall || !db.lib.nativeReplication(os.Getenv("AGENTPACK_IMPL_DB_CAPTURE"))) {
			return nil
		}
		native = true
		input := make([][]byte, 1, 1+2*len(scripts))
		input[0] = header
		for _, script := range scripts {
			input = append(input, []byte(script.name), script.sql)
		}
		_, err := db.call(ctx, op, input, false)
		return err
	})
	return native, err
}

// Replication migration policy is generated once and runs in the caller's
// transaction with either engine. The caller determines its capture ordering.
func runMigrationPolicy(ctx context.Context, conn *sql.Conn, scripts []schemaScript) error {
	if native, err := runNativeSchemaScripts(ctx, conn, dbMigrationPolicy, nil, scripts); err != nil || native {
		return err
	}
	for _, script := range scripts {
		if _, err := conn.ExecContext(ctx, string(script.sql)); err != nil {
			if script.name != "" {
				return fmt.Errorf("%s: %w", script.name, err)
			}
			return err
		}
	}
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
