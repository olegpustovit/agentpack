// Package state owns gateway state; launch setup must never open this store.
package state

import (
	"context"
	"database/sql"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"sync"
	"sync/atomic"
	"time"

	"github.com/ncruces/go-sqlite3"
	"github.com/ncruces/go-sqlite3/driver"
	"github.com/ncruces/go-sqlite3/ext/fts5"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// BusyTimeout is the SQLite busy_timeout for state.db.
const BusyTimeout = 30 * time.Second

// Creating WAL on an empty database can return SQLITE_BUSY without invoking
// SQLite's busy handler. Serialize the initial connection in this process.
var openWriter sync.Mutex

type Store struct {
	DB       *sql.DB
	Reader   *sql.DB
	home     string
	fields   map[string]tableFields
	site     atomic.Pointer[[]byte]
	served   int64
	servedMu sync.Mutex

	replicator          *Replicator
	replicationReads    *sql.DB
	nativeFieldConflict func(*dbFieldConflict) int32
	nativeSessionOwner  func(uint32, int64, int64, int64) int32
}

func Open(home string) (*Store, error) {
	if err := paths.EnsurePrivateDirectory(home); err != nil {
		return nil, fmt.Errorf("create state directory: %w", err)
	}
	path, err := filepath.Abs(filepath.Join(home, "state.db"))
	if err != nil {
		return nil, fmt.Errorf("state path: %w", err)
	}
	if err := prepareStateFile(path); err != nil {
		return nil, err
	}
	ctx := context.Background()
	lib := stateDBLibrary()
	params := url.Values{"_pragma": {"busy_timeout(" + strconv.FormatInt(BusyTimeout.Milliseconds(), 10) + ")", "journal_mode(WAL)", "synchronous(FULL)"}}
	dsn := "file:" + url.PathEscape(filepath.ToSlash(path)) + "?"
	// Keep statement rollback journals in memory and give large event writes
	// room to assemble dirty pages. WAL commits still use FULL synchronization.
	writerParams := url.Values{
		"_pragma": slices.Concat(params["_pragma"], []string{"temp_store(MEMORY)", "cache_size(-16384)"}),
		"_txlock": {"immediate"},
	}
	var writer *sql.DB
	if lib != nil {
		writer = sql.OpenDB(dbConnector{lib: lib, path: path, pragmas: writerParams["_pragma"], immediate: true})
	} else {
		writer, err = openStateWriter(dsn + writerParams.Encode())
	}
	if err != nil {
		return nil, fmt.Errorf("open state writer: %w", err)
	}
	writer.SetMaxOpenConns(1)
	writer.SetMaxIdleConns(1)
	openWriter.Lock()
	err = writer.Ping()
	openWriter.Unlock()
	if err != nil {
		return nil, errors.Join(fmt.Errorf("connect state writer: %w", err), writer.Close())
	}
	if err := migrate(ctx, writer, migrationFiles); err != nil {
		return nil, errors.Join(err, writer.Close())
	}
	if err := ensureCrewMemoryIndex(context.Background(), writer); err != nil {
		return nil, errors.Join(fmt.Errorf("open crew memory index: %w", err), writer.Close())
	}
	params.Add("_pragma", "query_only(1)")
	params.Set("_txlock", "deferred")
	openReader := func() (*sql.DB, error) {
		if lib != nil {
			return sql.OpenDB(dbConnector{lib: lib, path: path, pragmas: params["_pragma"]}), nil
		}
		return driver.Open(dsn+params.Encode(), fts5.Register)
	}
	reader, err := openReader()
	if err != nil {
		return nil, errors.Join(fmt.Errorf("open state reader: %w", err), writer.Close())
	}
	reader.SetMaxOpenConns(4)
	if err := reader.Ping(); err != nil {
		return nil, errors.Join(fmt.Errorf("connect state reader: %w", err), reader.Close(), writer.Close())
	}
	// The pure-Go VFS creates SQLite sidecars using the process umask.
	if err := secureStateSidecars(path); err != nil {
		return nil, errors.Join(err, reader.Close(), writer.Close())
	}
	// Bulk replication holds snapshots while scanning and encoding changes. Keep
	// those connections separate from short account, session and worker reads.
	replicationReads, err := openReader()
	if err != nil {
		return nil, errors.Join(fmt.Errorf("open replication reader: %w", err), reader.Close(), writer.Close())
	}
	replicationReads.SetMaxOpenConns(2)
	fields, err := loadFields(context.Background(), reader, SchemaVersion())
	if err != nil {
		return nil, errors.Join(err, replicationReads.Close(), reader.Close(), writer.Close())
	}
	store := &Store{DB: writer, Reader: reader, home: home, fields: fields, replicationReads: replicationReads}
	if lib != nil {
		store.nativeFieldConflict = lib.fieldConflict
		store.nativeSessionOwner = lib.sessionOwner
	}
	store.replicator = newReplicator(store)
	if err := store.catchUpServed(context.Background()); err != nil {
		return nil, errors.Join(fmt.Errorf("check restored state database: %w", err), store.Close())
	}
	return store, nil
}

func prepareStateFile(path string) error {
	info, err := os.Lstat(path)
	if errors.Is(err, os.ErrNotExist) {
		file, createErr := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_RDWR, 0600)
		if createErr == nil {
			if err := errors.Join(file.Chmod(0600), file.Close()); err != nil {
				return fmt.Errorf("secure state database: %w", err)
			}
			return nil
		}
		if !errors.Is(createErr, os.ErrExist) {
			return fmt.Errorf("create state database: %w", createErr)
		}
		info, err = os.Lstat(path)
	}
	if err != nil {
		return fmt.Errorf("inspect state database: %w", err)
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("state database must be a regular file: %s", path)
	}
	// Closing a separate raw descriptor releases this process's POSIX locks on
	// the inode, including locks held by SQLite connections from another Store.
	if info.Mode().Perm() != 0600 {
		if err := os.Chmod(path, 0600); err != nil {
			return fmt.Errorf("secure state database: %w", err)
		}
	}
	return nil
}

func secureStateSidecars(path string) error {
	for _, suffix := range []string{"-wal", "-shm"} {
		sidecar := path + suffix
		info, err := os.Lstat(sidecar)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return fmt.Errorf("inspect state sidecar: %w", err)
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("state sidecar must be a regular file: %s", sidecar)
		}
		if info.Mode().Perm() != 0600 {
			if err := os.Chmod(sidecar, 0600); err != nil {
				return fmt.Errorf("secure state sidecar: %w", err)
			}
		}
	}
	return nil
}

func (s *Store) Close() error {
	return errors.Join(s.replicationReads.Close(), s.Reader.Close(), s.DB.Close())
}

// WriteTransaction runs an operation on the canonical writer.
func (s *Store) WriteTransaction(ctx context.Context, run func(*sql.Tx) error) error {
	return Transaction(ctx, s.DB, run)
}

type transactionStarter interface {
	BeginTx(context.Context, *sql.TxOptions) (*sql.Tx, error)
}

// Transaction commits only when every operation succeeds; panics also roll back.
func Transaction(ctx context.Context, db transactionStarter, run func(*sql.Tx) error) (err error) {
	defer func() {
		// The driver stops a canceled busy wait with SQLITE_BUSY.
		if ctx.Err() != nil && errors.Is(err, sqlite3.BUSY) {
			err = errors.Join(ctx.Err(), err)
		}
	}()
	tx, err := db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if err := run(tx); err != nil {
		return err
	}
	return tx.Commit()
}
