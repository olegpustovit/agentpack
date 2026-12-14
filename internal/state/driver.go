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
	"sync"
	"unsafe"

	"github.com/ncruces/go-sqlite3"
	"github.com/ncruces/go-sqlite3/driver"
	"github.com/ncruces/go-sqlite3/ext/fts5"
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

// The native connection only runs migrations. Store readers, writers, and
// replication connections continue to use ncruces after this connection closes.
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
	open  func(*uintptr) int32
	call  func(uintptr, uint32, *dbBuffer, uintptr, *dbBuffer, uintptr) int32
	free  func(dbBuffer)
	close func(uintptr)
}

// Supported platforms install their loader at initialization. A validated
// library stays loaded for the process lifetime, as with libap_pm.
var loadDBSymbols func(string) (bind func(string, any) bool, unload func())
var processDB = sync.OnceValue(findDBLibrary)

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
	exe, err := os.Executable()
	if err != nil {
		return nil
	}
	name := "libap_db.so"
	switch runtime.GOOS {
	case "darwin":
		name = "libap_db.dylib"
	case "windows":
		name = "libap_db.dll"
	}
	dir := filepath.Join(filepath.Dir(exe), "..", "agentpack-libs", "db")
	versions, err := os.ReadDir(dir)
	if err != nil {
		return nil
	}
	for _, version := range versions {
		if lib := bindDBLibrary(filepath.Join(dir, version.Name(), name)); lib != nil {
			return lib
		}
		if runtime.GOOS == "windows" {
			if lib := bindDBLibrary(filepath.Join(dir, version.Name(), "ap_db.dll")); lib != nil {
				return lib
			}
		}
	}
	return nil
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
	if abi(&info) != 0 || info.major != 1 || info.size != uint32(unsafe.Sizeof(info)) ||
		!bind(prefix+"open", &lib.open) || !bind(prefix+"call", &lib.call) ||
		!bind(prefix+"free", &lib.free) || !bind(prefix+"close", &lib.close) {
		unload()
		return nil
	}
	return lib
}

type dbConnector struct {
	lib  *dbLibrary
	path string
}

func (c dbConnector) Driver() sqldriver.Driver { return c }
func (c dbConnector) Connect(ctx context.Context) (sqldriver.Conn, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return c.Open(c.path)
}

func (c dbConnector) Open(path string) (sqldriver.Conn, error) {
	conn := &dbConn{lib: c.lib}
	if status := c.lib.open(&conn.handle); status != 0 || conn.handle == 0 {
		return nil, fmt.Errorf("allocate libap_db handle: status %d", status)
	}
	if _, err := conn.call(1, [][]byte{[]byte(path)}, false); err != nil {
		conn.Close()
		return nil, fmt.Errorf("open state with libap_db: %w", err)
	}
	return conn, nil
}

type dbConn struct {
	lib    *dbLibrary
	handle uintptr
}

func (c *dbConn) Close() error {
	c.lib.close(c.handle)
	return nil
}

func (c *dbConn) Prepare(string) (sqldriver.Stmt, error) {
	return nil, errors.New("libap_db migration connection requires direct statements")
}

func (c *dbConn) Begin() (sqldriver.Tx, error) {
	return nil, errors.New("libap_db migration connection requires explicit transaction SQL")
}

func (c *dbConn) ExecContext(ctx context.Context, query string, args []sqldriver.NamedValue) (sqldriver.Result, error) {
	_, err := c.exec(ctx, query, args, false)
	return sqldriver.ResultNoRows, err
}

func (c *dbConn) QueryContext(ctx context.Context, query string, args []sqldriver.NamedValue) (sqldriver.Rows, error) {
	data, err := c.exec(ctx, query, args, true)
	if err != nil {
		return nil, err
	}
	if len(data) < 4 {
		return nil, errDBRows
	}
	count := binary.LittleEndian.Uint32(data)
	rows := &dbRows{data: data[4:]}
	if uint64(count)*4 > uint64(len(rows.data)) {
		return nil, errDBRows
	}
	rows.columns = make([]string, count)
	for i := range rows.columns {
		name, err := rows.field()
		if err != nil {
			return nil, err
		}
		rows.columns[i] = string(name)
	}
	return rows, nil
}

func (c *dbConn) exec(ctx context.Context, query string, args []sqldriver.NamedValue, rows bool) ([]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	input := make([][]byte, 1, 1+len(args))
	input[0] = []byte(query)
	for _, arg := range args {
		if arg.Name != "" {
			return nil, errors.New("libap_db requires positional SQL parameters")
		}
		var value []byte
		// These tags are SQLite's SQLITE_INTEGER through SQLITE_NULL.
		switch v := arg.Value.(type) {
		case int64:
			value = binary.LittleEndian.AppendUint64([]byte{1}, uint64(v))
		case float64:
			value = binary.LittleEndian.AppendUint64([]byte{2}, math.Float64bits(v))
		case string:
			value = append([]byte{3}, v...)
		case []byte:
			value = append([]byte{4}, v...)
		case nil:
			value = []byte{5}
		default:
			return nil, fmt.Errorf("unsupported libap_db SQL parameter %T", v)
		}
		input = append(input, value)
	}
	return c.call(2, input, rows)
}

func (c *dbConn) call(op uint32, input [][]byte, rows bool) ([]byte, error) {
	buffers := make([]dbBuffer, len(input))
	for i, data := range input {
		buffers[i] = dbBuffer{ptr: unsafe.SliceData(data), len: uintptr(len(data))}
	}
	var output [2]dbBuffer
	n := 1
	if rows {
		n = 2
	}
	status := c.lib.call(c.handle, op, &buffers[0], uintptr(len(buffers)), &output[0], uintptr(n))
	runtime.KeepAlive(buffers)
	for _, buf := range output[:n] {
		if buf.ptr != nil {
			defer c.lib.free(buf)
		}
	}
	if status != 0 {
		buf := output[n-1]
		if buf.ptr != nil && buf.len != 0 {
			return nil, fmt.Errorf("libap_db: %s", unsafe.Slice(buf.ptr, buf.len))
		}
		return nil, fmt.Errorf("libap_db operation %d: status %d", op, status)
	}
	if rows {
		return slices.Clone(unsafe.Slice(output[0].ptr, output[0].len)), nil
	}
	return nil, nil
}

var errDBRows = errors.New("malformed libap_db query result")

type dbRows struct {
	columns []string
	data    []byte
}

func (r *dbRows) Columns() []string { return r.columns }
func (r *dbRows) Close() error      { return nil }

func (r *dbRows) field() ([]byte, error) {
	if len(r.data) < 4 {
		return nil, errDBRows
	}
	n := binary.LittleEndian.Uint32(r.data)
	r.data = r.data[4:]
	if uint64(n) > uint64(len(r.data)) {
		return nil, errDBRows
	}
	field := r.data[:n]
	r.data = r.data[n:]
	return field, nil
}

func (r *dbRows) Next(values []sqldriver.Value) error {
	if len(r.data) == 0 {
		return io.EOF
	}
	for i := range values {
		if len(r.data) == 0 {
			return errDBRows
		}
		kind := r.data[0]
		r.data = r.data[1:]
		field, err := r.field()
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
