package state

import (
	"context"
	"crypto/rand"
	"database/sql"
	sqldriver "database/sql/driver"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"
	"unsafe"

	"github.com/ncruces/go-sqlite3"
	"github.com/ncruces/go-sqlite3/driver"
	"github.com/ncruces/go-sqlite3/ext/fts5"
	"github.com/olegpustovit/agentpack/internal/native"
)

func openStateWriter(dsn string) (*sql.DB, error) {
	return driver.Open(dsn, func(conn *sqlite3.Conn) error {
		if err := fts5.Register(conn); err != nil {
			return err
		}
		// A transaction and its capture triggers share a token until commit or rollback.
		var token string
		conn.CommitHook(func() bool { token = ""; return true })
		conn.RollbackHook(func() { token = "" })
		return conn.CreateFunction("replica_batch", 0, sqlite3.INNOCUOUS, func(ctx sqlite3.Context, _ ...sqlite3.Value) {
			if token == "" {
				var random [16]byte
				rand.Read(random[:])
				token = hex.EncodeToString(random[:])
			}
			ctx.ResultText(token)
		})
	})
}

type dbBuffer struct {
	ptr *byte
	len uintptr
}

type dbABI struct {
	size         uint32
	major, minor uint16
	caps         uint64
}

type dbLibrary struct {
	sessionOwner                                                            func(uint32, int64, int64, int64) int32
	fieldConflict                                                           func(*dbFieldConflict) int32
	typedReads, typedApply, migrationRange, captureInstall, migrationPolicy bool
	archiveJournal, completeReplay, eventApply, fieldWrite, freshBootstrap  bool
	typedEventApply, deferredReplay, batchPersist, pageFinish               bool
	pageTransaction, collectTombstones, typedArchiveJournal                 bool
	typedFieldWrite, typedFieldConflict, typedSessionOwner                  bool
	typedCrewThreadOwner, legacyIncarnation, archiveReads                   bool
	crewMemoryDecision, batchTransaction                                    bool
	emptyOriginPage, borrowedResults                                        bool
	open                                                                    func(*uintptr) int32
	call                                                                    func(uintptr, uint32, *dbBuffer, uintptr, *dbBuffer, uintptr) int32
	free                                                                    func(dbBuffer)
	close                                                                   func(uintptr)
	cancel                                                                  func(uintptr, uint8)
}

// Default dispatch requires the complete typed replication path. An explicit
// Rust override still permits partial implementations and their SQL fallbacks.
func (lib *dbLibrary) nativeReplication(mode string) bool {
	switch mode {
	case "rust":
		return true
	case "":
		return lib.captureInstall && lib.typedReads && lib.typedApply && lib.completeReplay &&
			lib.typedEventApply && lib.deferredReplay && lib.batchPersist && lib.pageFinish &&
			lib.pageTransaction && lib.collectTombstones && lib.typedArchiveJournal && lib.typedFieldWrite &&
			lib.typedFieldConflict && lib.typedSessionOwner && lib.typedCrewThreadOwner && lib.legacyIncarnation &&
			lib.archiveReads && lib.crewMemoryDecision && lib.batchTransaction && lib.emptyOriginPage
	default:
		return false
	}
}

// Supported platforms install their loader at initialization. A validated
// library stays loaded for the process lifetime, as with libap_pm.
var loadDBSymbols func(string) (bind func(string, any) bool, unload func())
var processDB = sync.OnceValue(findDBLibrary)

func stateDBLibrary() *dbLibrary {
	if os.Getenv("AGENTPACK_IMPL_DB") == "go" {
		return nil
	}
	return processDB()
}

func findDBLibrary() *dbLibrary {
	if loadDBSymbols == nil {
		return nil
	}
	if override := os.Getenv("AGENTPACK_LIB_DB"); override != "" {
		path, err := filepath.Abs(override)
		if err != nil {
			return nil
		}
		return bindDBLibrary(path)
	}
	var lib *dbLibrary
	native.FindInstalledLibrary("db", 1, func(path string) bool {
		lib = bindDBLibrary(path)
		return lib != nil
	})
	return lib
}

func bindDBLibrary(path string) *dbLibrary {
	bind, unload := loadDBSymbols(path)
	if bind == nil {
		return nil
	}
	var abi func(*dbABI) int32
	info := dbABI{size: uint32(unsafe.Sizeof(dbABI{}))}
	lib := new(dbLibrary)
	prefix := "ap_db_"
	if !bind(prefix+"abi", &abi) {
		prefix = "libap_db_"
		if !bind(prefix+"abi", &abi) {
			unload()
			return nil
		}
	}
	if abi(&info) != 0 || info.major != 1 || info.caps&1 == 0 || info.size != uint32(unsafe.Sizeof(info)) ||
		!bind(prefix+"open", &lib.open) || !bind(prefix+"call", &lib.call) ||
		!bind(prefix+"cancel", &lib.cancel) || !bind(prefix+"free", &lib.free) || !bind(prefix+"close", &lib.close) {
		unload()
		return nil
	}
	lib.typedReads = info.caps&2 != 0
	lib.typedApply = info.caps&4 != 0
	lib.migrationRange = info.caps&8 != 0
	lib.captureInstall = info.caps&16 != 0
	lib.migrationPolicy = info.caps&128 != 0
	lib.archiveJournal = info.caps&256 != 0
	lib.completeReplay = info.caps&512 != 0
	lib.eventApply = info.caps&1024 != 0
	lib.fieldWrite = info.minor >= 1 && info.caps&2048 != 0
	lib.freshBootstrap = info.minor >= 2 && info.caps&4096 != 0
	lib.typedEventApply = info.minor >= 3 && info.caps&8192 != 0
	lib.deferredReplay = info.minor >= 4 && info.caps&16384 != 0
	lib.batchPersist = info.minor >= 5 && info.caps&32768 != 0
	lib.pageFinish = info.minor >= 6 && info.caps&65536 != 0
	lib.pageTransaction = lib.pageFinish && info.minor >= 7 && info.caps&131072 != 0
	lib.collectTombstones = info.minor >= 8 && info.caps&262144 != 0
	lib.typedArchiveJournal = info.minor >= 9 && info.caps&524288 != 0
	lib.typedFieldWrite = info.minor >= 10 && info.caps&1048576 != 0
	lib.typedFieldConflict = info.minor >= 11 && info.caps&2097152 != 0
	lib.typedSessionOwner = info.minor >= 12 && info.caps&(1<<22) != 0
	lib.typedCrewThreadOwner = info.minor >= 13 && info.caps&(1<<23) != 0
	lib.legacyIncarnation = info.minor >= 14 && info.caps&(1<<24) != 0
	lib.archiveReads = info.minor >= 15 && info.caps&(1<<25) != 0
	lib.crewMemoryDecision = info.minor >= 16 && info.caps&(1<<26) != 0
	lib.batchTransaction = lib.pageTransaction && info.minor >= 17 && info.caps&(1<<27) != 0
	lib.emptyOriginPage = info.minor >= 18 && info.caps&(1<<28) != 0
	lib.borrowedResults = info.minor >= 19 && info.caps&(1<<29) != 0
	if lib.borrowedResults && !bind(prefix+"call_borrowed", &lib.call) {
		unload()
		return nil
	}
	if info.caps&32 != 0 && !bind(prefix+"field_conflict", &lib.fieldConflict) {
		unload()
		return nil
	}
	if info.caps&64 != 0 && !bind(prefix+"session_owner", &lib.sessionOwner) {
		unload()
		return nil
	}
	return lib
}

type dbStatementOp uint32

// Keep these in sync with libap_db's typed read ABI.
const (
	dbReadSchema dbStatementOp = 10 + iota
	dbReadSite
	dbReadVersion
	dbReadPositions
	dbReadPosition
	dbReadOriginPage
	dbReadIngestionPage
	dbReadOriginBatch
	dbReadIngestionBatch
	dbApplyMode
	dbApplyReserveBatch
	dbApplyAppendLog
	dbApplySetPosition
	dbApplySetCursor
	dbApplyQuarantine
	dbApplyMergeHLC
	dbApplySaveDeferred
	dbApplyDeleteDeferred
	dbApplyDeleteLog
	dbApplyReplayVersion
	dbApplyRecordReplay
	dbApplyReplayVisibility
)

type dbStatementKey struct{}

func withDBOp(ctx context.Context, op dbStatementOp) context.Context {
	return context.WithValue(ctx, dbStatementKey{}, op)
}

const (
	dbOpen                = 1
	dbExec                = 3
	dbPrepare             = 4
	dbBind                = 5
	dbStep                = 6
	dbReset               = 7
	dbFinalize            = 8
	dbAutocommit          = 9
	dbMigrate             = 32
	dbInstallCapture      = 33
	dbMigrationPolicy     = 34
	dbApplyArchiveJournal = 35
	dbApplyCompleteReplay = 36
	dbApplyEvent          = 37
	dbApplyField          = 38
	dbBootstrap           = 39
	dbApplyTypedEvent     = 40
	dbReadDeferredReplay  = 41
	dbReconcileReplay     = 42
	dbApplyPersistBatch   = 43
	dbApplyFinishPage     = 44
	dbApplyPageTx         = 45
	dbCollectTombstones   = 46
	dbTypedArchiveJournal = 47
	dbTypedFieldWrite     = 48
	dbReadFieldConflict   = 49
	dbReadSessionOwner    = 50
	dbReadCrewThreadOwner = 51
	dbReadLegacyStamp     = 52
	dbReadArchiveClock    = 53
	dbReadPruneBody       = 54
	dbReadArchiveGuard    = 55
	dbReadCrewMemoryWin   = 56
	dbApplyBatchTx        = 57
	dbReadEmptyOriginPage = 58
)

type dbConnector struct {
	lib       *dbLibrary
	path      string
	pragmas   []string
	immediate bool
	readOnly  bool
}

func (c dbConnector) Driver() sqldriver.Driver            { return c }
func (c dbConnector) Open(string) (sqldriver.Conn, error) { return c.Connect(context.Background()) }
func (c dbConnector) Connect(ctx context.Context) (sqldriver.Conn, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	conn := &dbConn{lib: c.lib, immediate: c.immediate, queryOnly: slices.Contains(c.pragmas, "query_only(1)")}
	if status := c.lib.open(&conn.handle); status != 0 || conn.handle == 0 {
		return nil, fmt.Errorf("allocate libap_db handle: status %d", status)
	}
	mode := byte(2) // SQLITE_OPEN_READWRITE
	if c.readOnly {
		mode = 1
	} // SQLITE_OPEN_READONLY
	if _, err := conn.call(ctx, dbOpen, [][]byte{[]byte(c.path), {mode}}, false); err != nil {
		return nil, errors.Join(fmt.Errorf("open state with libap_db: %w", err), conn.Close())
	}
	if _, err := conn.call(ctx, dbExec, [][]byte{[]byte("PRAGMA " + strings.Join(c.pragmas, "; PRAGMA "))}, false); err != nil {
		return nil, errors.Join(fmt.Errorf("configure libap_db: %w", err), conn.Close())
	}
	return conn, nil
}

type dbConn struct {
	lib                                *dbLibrary
	handle                             uintptr
	immediate, queryOnly, pageTx       bool
	inTx, aborted, resetQueryOnly, bad bool
}

func (c *dbConn) Close() error {
	c.lib.close(c.handle)
	return nil
}

func (c *dbConn) IsValid() bool { return !c.bad }

func (c *dbConn) Prepare(query string) (sqldriver.Stmt, error) {
	return c.PrepareContext(context.Background(), query)
}

func (c *dbConn) PrepareContext(ctx context.Context, query string) (sqldriver.Stmt, error) {
	if op, ok := c.typedOp(ctx); ok {
		return c.prepare(ctx, uint32(op), nil)
	}
	return c.prepare(ctx, dbPrepare, []byte(query))
}

func (c *dbConn) typedOp(ctx context.Context) (dbStatementOp, bool) {
	op, ok := ctx.Value(dbStatementKey{}).(dbStatementOp)
	if op == dbReadDeferredReplay {
		return op, c.lib.deferredReplay
	}
	if op == dbReadLegacyStamp {
		return op, c.lib.legacyIncarnation
	}
	if op >= dbReadArchiveClock && op <= dbReadArchiveGuard {
		return op, c.lib.archiveReads
	}
	if op == dbReadCrewMemoryWin {
		return op, c.lib.crewMemoryDecision
	}
	if op == dbReadEmptyOriginPage {
		return op, c.lib.emptyOriginPage
	}
	if op >= dbApplyMode {
		return op, ok && c.lib.typedApply
	}
	return op, ok && c.lib.typedReads
}

// The caller supplies SQL for the Go rollback driver. Native libraries with
// typed reads select the statement by operation ID instead.
func (c *dbConn) QueryContext(ctx context.Context, _ string, args []sqldriver.NamedValue) (sqldriver.Rows, error) {
	op, ok := c.typedOp(ctx)
	if !ok {
		return nil, sqldriver.ErrSkip
	}
	stmt, err := c.prepare(ctx, uint32(op), nil)
	if err != nil {
		return nil, err
	}
	rows, err := stmt.QueryContext(ctx, args)
	if err != nil {
		return nil, errors.Join(err, stmt.Close())
	}
	return &dbReadRows{Rows: rows, stmt: stmt}, nil
}

type dbReadRows struct {
	sqldriver.Rows
	stmt *dbStmt
}

func (r *dbReadRows) Close() error { return errors.Join(r.Rows.Close(), r.stmt.Close()) }

func (c *dbConn) prepare(ctx context.Context, op uint32, query []byte) (*dbStmt, error) {
	if err := c.checkTx(); err != nil {
		return nil, err
	}
	data, err := c.call(ctx, op, [][]byte{query}, true)
	if err != nil {
		return nil, err
	}
	if len(data) < 12 {
		return nil, errDBRows
	}
	stmt := &dbStmt{conn: c, id: [4]byte(data[:4]), inputs: int(binary.LittleEndian.Uint32(data[4:]))}
	names := dbFields(data[12:])
	count := binary.LittleEndian.Uint32(data[8:])
	if uint64(count)*4 > uint64(len(names)) {
		return nil, errors.Join(errDBRows, stmt.Close())
	}
	stmt.columns = make([]string, count)
	for i := range stmt.columns {
		name, err := names.field()
		if err != nil {
			return nil, errors.Join(err, stmt.Close())
		}
		stmt.columns[i] = string(name)
	}
	return stmt, nil
}

func (c *dbConn) Begin() (sqldriver.Tx, error) {
	return c.BeginTx(context.Background(), sqldriver.TxOptions{})
}

func (c *dbConn) BeginTx(ctx context.Context, opts sqldriver.TxOptions) (sqldriver.Tx, error) {
	if c.lib.pageTransaction && ctx.Value(dbPageTransactionKey{}) == true {
		c.pageTx = true
		if err := c.callPageTx(ctx, "BEGIN"); err != nil {
			return nil, errors.Join(err, c.Rollback())
		}
		c.inTx = true
		return c, nil
	}
	begin := "BEGIN DEFERRED"
	switch sql.IsolationLevel(opts.Isolation) {
	case sql.LevelDefault:
		if c.immediate && !opts.ReadOnly {
			begin = "BEGIN IMMEDIATE"
		}
	case sql.LevelSerializable:
		begin = "BEGIN IMMEDIATE"
	case sql.LevelLinearizable:
		begin = "BEGIN EXCLUSIVE"
	default:
		return nil, fmt.Errorf("unsupported SQLite transaction isolation %d", opts.Isolation)
	}
	if _, err := c.ExecContext(ctx, begin, nil); err != nil {
		return nil, errors.Join(err, c.Rollback())
	}
	c.inTx = true
	if opts.ReadOnly && !c.queryOnly {
		c.resetQueryOnly = true
		if _, err := c.ExecContext(ctx, "PRAGMA query_only(1)", nil); err != nil {
			return nil, errors.Join(err, c.Rollback())
		}
	}
	return c, nil
}

func (c *dbConn) Commit() error   { return c.finish("COMMIT") }
func (c *dbConn) Rollback() error { return c.finish("ROLLBACK") }

func (c *dbConn) autocommit() bool {
	data, err := c.call(context.Background(), dbAutocommit, [][]byte{nil}, true)
	return err == nil && len(data) == 1 && data[0] == 1
}

func (c *dbConn) checkTx() error {
	if c.inTx && c.aborted {
		return sqlite3.ABORT_ROLLBACK
	}
	return nil
}

func (c *dbConn) finish(sql string) error {
	c.inTx, c.aborted = false, false
	ctx := context.Background()
	var err error
	if c.pageTx {
		c.pageTx = false
		if sql == "COMMIT" && c.autocommit() {
			err = errors.Join(sqlite3.ABORT_ROLLBACK, c.callPageTx(ctx, "ROLLBACK"))
		} else {
			err = c.callPageTx(ctx, sql)
			if err != nil && sql == "COMMIT" {
				err = errors.Join(err, c.callPageTx(ctx, "ROLLBACK"))
			}
		}
		c.bad = !c.autocommit()
		return err
	}
	if !c.autocommit() {
		_, err = c.ExecContext(ctx, sql, nil)
		if err != nil && sql == "COMMIT" && !c.autocommit() {
			_, rollbackErr := c.ExecContext(ctx, "ROLLBACK", nil)
			err = errors.Join(err, rollbackErr)
		}
	} else if sql == "COMMIT" {
		err = sqlite3.ABORT_ROLLBACK
	}
	c.bad = !c.autocommit()
	if c.resetQueryOnly {
		_, resetErr := c.ExecContext(ctx, "PRAGMA query_only(0)", nil)
		c.resetQueryOnly = false
		c.bad = c.bad || resetErr != nil
		err = errors.Join(err, resetErr)
	}
	return err
}

func (c *dbConn) callPageTx(ctx context.Context, action string) error {
	_, err := c.call(ctx, dbApplyPageTx, [][]byte{[]byte(action)}, false)
	return err
}

func (c *dbConn) ExecContext(ctx context.Context, query string, args []sqldriver.NamedValue) (sqldriver.Result, error) {
	if err := c.checkTx(); err != nil {
		return nil, err
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbApplyBatchTx && c.lib.batchTransaction {
		input, err := dbParameters([][]byte{[]byte(query)}, args)
		if err != nil {
			return nil, err
		}
		_, err = c.call(ctx, dbApplyBatchTx, input, false)
		return dbResult{}, err
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbTypedArchiveJournal && c.lib.typedArchiveJournal {
		input, err := dbParameters([][]byte{nil}, args)
		if err != nil {
			return nil, err
		}
		data, err := c.call(ctx, dbTypedArchiveJournal, input, true)
		return dbResultFrom(data, err)
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbApplyArchiveJournal && c.lib.archiveJournal {
		input := [][]byte{[]byte(archiveApplyModeSQL), []byte(query)}
		for _, arg := range args {
			value, ok := arg.Value.(string)
			if !ok || arg.Name != "" {
				return nil, errors.New("archive journal requires positional text parameters")
			}
			input = append(input, append([]byte{3}, value...))
		}
		data, err := c.call(ctx, dbApplyArchiveJournal, input, true)
		return dbResultFrom(data, err)
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbApplyCompleteReplay && c.lib.completeReplay ||
		op == dbReconcileReplay && c.lib.deferredReplay || op == dbApplyPersistBatch && c.lib.batchPersist ||
		op == dbApplyFinishPage && c.lib.pageFinish || op == dbCollectTombstones && c.lib.collectTombstones {
		input, err := dbParameters([][]byte{nil}, args)
		if err != nil {
			return nil, err
		}
		_, err = c.call(ctx, uint32(op), input, false)
		return dbResult{}, err
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbApplyTypedEvent && c.lib.typedEventApply || op == dbApplyEvent && c.lib.eventApply {
		input := [][]byte{[]byte(query)}
		if op == dbApplyEvent {
			input = [][]byte{[]byte(eventApplyDecision), []byte(query), []byte(eventApplyClock)}
		}
		input, err := dbParameters(input, args)
		if err != nil {
			return nil, err
		}
		data, err := c.call(ctx, uint32(op), input, true)
		if err != nil {
			return nil, err
		}
		if len(data) != 1 || data[0] > 1 {
			return nil, errDBRows
		}
		return dbResult{changes: int64(data[0])}, nil
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbReadFieldConflict && c.lib.typedFieldConflict ||
		op == dbReadSessionOwner && c.lib.typedSessionOwner || op == dbReadCrewThreadOwner && c.lib.typedCrewThreadOwner {
		input, err := dbParameters([][]byte{nil}, args)
		if err != nil {
			return nil, err
		}
		data, err := c.call(ctx, uint32(op), input, true)
		if err != nil {
			return nil, err
		}
		if len(data) != 1 || data[0] > 2 || op == dbReadCrewThreadOwner && data[0] > 1 {
			return nil, errDBRows
		}
		return dbResult{changes: int64(data[0])}, nil
	}
	if op, _ := ctx.Value(dbStatementKey{}).(dbStatementOp); op == dbTypedFieldWrite && c.lib.typedFieldWrite || op == dbApplyField && c.lib.fieldWrite {
		input, err := dbParameters([][]byte{[]byte(query)}, args)
		if err != nil {
			return nil, err
		}
		data, err := c.call(ctx, uint32(op), input, true)
		if err != nil {
			return nil, err
		}
		if len(data) > 1 || len(data) == 1 && data[0] != 1 {
			return nil, errDBRows
		}
		return dbResult{changes: 1 - int64(len(data))}, nil
	}
	if len(args) != 0 {
		return nil, sqldriver.ErrSkip
	}
	data, err := c.call(ctx, dbExec, [][]byte{[]byte(query)}, true)
	return dbResultFrom(data, err)
}

type dbResult struct{ id, changes int64 }

func (r dbResult) LastInsertId() (int64, error) { return r.id, nil }
func (r dbResult) RowsAffected() (int64, error) { return r.changes, nil }

func dbResultFrom(data []byte, err error) (sqldriver.Result, error) {
	if err != nil {
		return nil, err
	}
	if len(data) != 16 {
		return nil, errDBRows
	}
	return dbResult{int64(binary.LittleEndian.Uint64(data)), int64(binary.LittleEndian.Uint64(data[8:]))}, nil
}

type dbStmt struct {
	conn    *dbConn
	id      [4]byte
	inputs  int
	columns []string
}

func (s *dbStmt) NumInput() int { return s.inputs }
func (s *dbStmt) Close() error {
	_, err := s.conn.call(context.Background(), dbFinalize, [][]byte{s.id[:]}, false)
	return err
}

func (s *dbStmt) Exec(args []sqldriver.Value) (sqldriver.Result, error) {
	return s.ExecContext(context.Background(), dbNamedValues(args))
}

func (s *dbStmt) Query(args []sqldriver.Value) (sqldriver.Rows, error) {
	return s.QueryContext(context.Background(), dbNamedValues(args))
}

func dbNamedValues(args []sqldriver.Value) []sqldriver.NamedValue {
	values := make([]sqldriver.NamedValue, len(args))
	for i, value := range args {
		values[i] = sqldriver.NamedValue{Ordinal: i + 1, Value: value}
	}
	return values
}

func (s *dbStmt) reset() error {
	_, err := s.conn.call(context.Background(), dbReset, [][]byte{s.id[:]}, false)
	return err
}

func (s *dbStmt) ExecContext(ctx context.Context, args []sqldriver.NamedValue) (sqldriver.Result, error) {
	data, err := s.bind(ctx, args, true)
	resetErr := s.reset()
	if err != nil {
		return nil, err
	}
	return dbResultFrom(data, resetErr)
}

func (s *dbStmt) QueryContext(ctx context.Context, args []sqldriver.NamedValue) (sqldriver.Rows, error) {
	if _, err := s.bind(ctx, args, false); err != nil {
		return nil, errors.Join(err, s.reset())
	}
	return &dbRows{stmt: s, ctx: ctx}, nil
}

func (s *dbStmt) CheckNamedValue(arg *sqldriver.NamedValue) error {
	if t, ok := arg.Value.(time.Time); ok {
		arg.Value = t.Format(time.RFC3339Nano)
		return nil
	}
	return sqldriver.ErrSkip
}

func (s *dbStmt) bind(ctx context.Context, args []sqldriver.NamedValue, exec bool) ([]byte, error) {
	if err := s.conn.checkTx(); err != nil {
		return nil, err
	}
	input := make([][]byte, 1, 1+len(args))
	input[0] = s.id[:]
	if exec {
		input[0] = append(input[0], 1)
	}
	input, err := dbParameters(input, args)
	if err != nil {
		return nil, err
	}
	return s.conn.call(ctx, dbBind, input, exec)
}

func dbParameters(input [][]byte, args []sqldriver.NamedValue) ([][]byte, error) {
	for _, arg := range args {
		if arg.Name != "" {
			return nil, errors.New("libap_db requires positional SQL parameters")
		}
		var value []byte
		switch v := arg.Value.(type) {
		case bool:
			var integer uint64
			if v {
				integer = 1
			}
			value = binary.LittleEndian.AppendUint64([]byte{1}, integer)
		case int64:
			value = binary.LittleEndian.AppendUint64([]byte{1}, uint64(v))
		case float64:
			value = binary.LittleEndian.AppendUint64([]byte{2}, math.Float64bits(v))
		case string:
			value = append([]byte{3}, v...)
		case []byte:
			if v == nil {
				value = []byte{5}
			} else {
				value = append([]byte{4}, v...)
			}
		case nil:
			value = []byte{5}
		default:
			return nil, fmt.Errorf("unsupported libap_db SQL parameter %T", v)
		}
		input = append(input, value)
	}
	return input, nil
}

func (c *dbConn) call(ctx context.Context, op uint32, input [][]byte, data bool) ([]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if ctx.Done() != nil {
		done := make(chan struct{})
		stop := context.AfterFunc(ctx, func() {
			c.lib.cancel(c.handle, 1)
			close(done)
		})
		defer func() {
			if !stop() {
				<-done
				c.lib.cancel(c.handle, 0)
			}
		}()
	}
	buffers := make([]dbBuffer, len(input))
	for i, bytes := range input {
		buffers[i] = dbBuffer{ptr: unsafe.SliceData(bytes), len: uintptr(len(bytes))}
	}
	var output [2]dbBuffer
	n := 1
	if data {
		n = 2
	}
	status := c.lib.call(c.handle, op, &buffers[0], uintptr(len(buffers)), &output[0], uintptr(n))
	runtime.KeepAlive(buffers)
	if !c.lib.borrowedResults {
		for _, buf := range output[:n] {
			if buf.ptr != nil {
				defer c.lib.free(buf)
			}
		}
	}
	if status != 0 {
		buf := output[n-1]
		msg := unsafe.Slice(buf.ptr, buf.len)
		var err error
		if op >= dbExec && len(msg) >= 4 {
			code := sqlite3.ExtendedErrorCode(binary.LittleEndian.Uint32(msg))
			msg = msg[4:]
			err = dbSQLError{code, string(msg)}
		} else if len(msg) != 0 {
			err = fmt.Errorf("libap_db: %s", msg)
		} else {
			err = fmt.Errorf("libap_db operation %d: status %d", op, status)
		}
		if op != dbAutocommit && c.inTx && !c.aborted {
			c.aborted = c.autocommit()
		}
		if ctx.Err() != nil && (errors.Is(err, sqlite3.BUSY) || errors.Is(err, sqlite3.INTERRUPT)) {
			err = errors.Join(ctx.Err(), err)
		}
		return nil, err
	}
	if data {
		return slices.Clone(unsafe.Slice(output[0].ptr, output[0].len)), nil
	}
	return nil, nil
}

type dbSQLError struct {
	code    sqlite3.ExtendedErrorCode
	message string
}

func (e dbSQLError) Error() string { return "libap_db: " + e.message }
func (e dbSQLError) Is(target error) bool {
	switch code := target.(type) {
	case sqlite3.ErrorCode:
		return code == sqlite3.ErrorCode(e.code&255)
	case sqlite3.ExtendedErrorCode:
		return code == e.code
	}
	return false
}

var errDBRows = errors.New("malformed libap_db result")

type dbFields []byte

func (r *dbFields) field() ([]byte, error) {
	if len(*r) < 4 {
		return nil, errDBRows
	}
	n := binary.LittleEndian.Uint32(*r)
	*r = (*r)[4:]
	if uint64(n) > uint64(len(*r)) {
		return nil, errDBRows
	}
	field := (*r)[:n]
	*r = (*r)[n:]
	return field, nil
}

type dbRows struct {
	stmt *dbStmt
	ctx  context.Context
}

func (r *dbRows) Columns() []string { return r.stmt.columns }
func (r *dbRows) Close() error      { return r.stmt.reset() }

func (r *dbRows) Next(values []sqldriver.Value) error {
	if err := r.stmt.conn.checkTx(); err != nil {
		return err
	}
	data, err := r.stmt.conn.call(r.ctx, dbStep, [][]byte{r.stmt.id[:]}, true)
	if err != nil {
		return err
	}
	if len(data) == 0 {
		return io.EOF
	}
	fields := dbFields(data[1:])
	for i := range values {
		if len(fields) == 0 {
			return errDBRows
		}
		kind := fields[0]
		fields = fields[1:]
		field, err := fields.field()
		if err != nil {
			return err
		}
		switch kind {
		case 1, 2:
			if len(field) != 8 {
				return errDBRows
			}
			n := binary.LittleEndian.Uint64(field)
			if kind == 1 {
				values[i] = int64(n)
			} else {
				values[i] = math.Float64frombits(n)
			}
		case 3:
			values[i] = string(field)
		case 4:
			values[i] = field
		case 5:
			values[i] = nil
		default:
			return errDBRows
		}
	}
	return nil
}
