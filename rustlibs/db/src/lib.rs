//! ABI v1. Open a handle, then call op 1 with a UTF-8 path and op 2 with SQL.
//! Op 2 takes optional positional parameters after the SQL. Each parameter is
//! a SQLite type byte followed by its data (numbers are little-endian 64-bit).
//! With two outputs, op 2 returns rows in the first and errors in the last.
//! A row result starts with a little-endian u32 column count and length-prefixed
//! names, followed by cells (type byte, u32 length, data). With one output,
//! op 2 discards rows and only returns errors. Handles are used serially.

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::slice;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const SQLITE_INTEGER: u8 = 1;
const SQLITE_FLOAT: u8 = 2;
const SQLITE_TEXT: u8 = 3;
const SQLITE_BLOB: u8 = 4;
const SQLITE_NULL: u8 = 5;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;

// Opaque SQLite objects. Their storage and the replica token's entropy belong to SQLite.
type Db = c_void;
type Stmt = c_void;
type Context = c_void;

extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut *mut Db,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: *mut Db) -> c_int;
    fn sqlite3_busy_timeout(db: *mut Db, milliseconds: c_int) -> c_int;
    fn sqlite3_errmsg(db: *mut Db) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: *mut Db,
        sql: *const c_char,
        len: c_int,
        stmt: *mut *mut Stmt,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_finalize(stmt: *mut Stmt) -> c_int;
    fn sqlite3_step(stmt: *mut Stmt) -> c_int;
    fn sqlite3_bind_parameter_count(stmt: *mut Stmt) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut Stmt, pos: c_int, value: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut Stmt, pos: c_int, value: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut Stmt,
        pos: c_int,
        data: *const u8,
        len: c_int,
        drop: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut Stmt,
        pos: c_int,
        data: *const u8,
        len: c_int,
        drop: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_null(stmt: *mut Stmt, pos: c_int) -> c_int;
    fn sqlite3_column_count(stmt: *mut Stmt) -> c_int;
    fn sqlite3_column_name(stmt: *mut Stmt, col: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut Stmt, col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Stmt, col: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut Stmt, col: c_int) -> f64;
    fn sqlite3_column_blob(stmt: *mut Stmt, col: c_int) -> *const u8;
    fn sqlite3_column_text(stmt: *mut Stmt, col: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: *mut Stmt, col: c_int) -> c_int;
    fn sqlite3_create_function_v2(
        db: *mut Db,
        name: *const c_char,
        nargs: c_int,
        flags: c_int,
        data: *mut c_void,
        call: unsafe extern "C" fn(*mut Context, c_int, *mut *mut c_void),
        step: *const c_void,
        final_: *const c_void,
        destroy: *const c_void,
    ) -> c_int;
    fn sqlite3_user_data(ctx: *mut Context) -> *mut c_void;
    fn sqlite3_result_text(ctx: *mut Context, text: *const u8, len: c_int, drop: *const c_void);
    fn sqlite3_randomness(len: c_int, out: *mut u8);
    fn sqlite3_commit_hook(
        db: *mut Db,
        call: unsafe extern "C" fn(*mut c_void) -> c_int,
        data: *mut c_void,
    ) -> *mut c_void;
    fn sqlite3_rollback_hook(
        db: *mut Db,
        call: unsafe extern "C" fn(*mut c_void),
        data: *mut c_void,
    ) -> *mut c_void;
}

struct Handle {
    db: *mut Db,
    token: [u8; 32],
}

unsafe extern "C" fn replica_batch(ctx: *mut Context, _: c_int, _: *mut *mut c_void) {
    let token = &mut *sqlite3_user_data(ctx).cast::<[u8; 32]>();
    if token[0] == 0 {
        let mut bytes = [0u8; 16];
        sqlite3_randomness(16, bytes.as_mut_ptr());
        let hex = b"0123456789abcdef";
        for (pair, byte) in token.chunks_exact_mut(2).zip(bytes) {
            pair[0] = hex[(byte >> 4) as usize];
            pair[1] = hex[(byte & 15) as usize];
        }
    }
    sqlite3_result_text(ctx, token.as_ptr(), 32, null());
}

unsafe extern "C" fn rollback(data: *mut c_void) {
    *data.cast::<u8>() = 0;
}

unsafe extern "C" fn commit(data: *mut c_void) -> c_int {
    rollback(data);
    0
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    *out = ap_abi::info();
    ERR_OK
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_open(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    *out = Box::into_raw(Box::new(Handle {
        db: null_mut(),
        token: [0; 32],
    }))
    .cast();
    ERR_OK
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_call(
    h: *mut c_void,
    op: u32,
    input: *const ApBuf,
    nin: usize,
    output: *mut ApBuf,
    nout: usize,
) -> i32 {
    if !matches!(op, 1 | 2) {
        return ERR_UNSUPPORTED;
    }
    if h.is_null() || input.is_null() || nin == 0 || (nout != 0 && output.is_null()) || nout > 2 {
        return ERR_FAILED;
    }
    let handle = h.cast::<Handle>();
    let db = (*handle).db;
    let input = slice::from_raw_parts(input, nin);
    let mut result = Vec::new();
    let status = match (op, buf_bytes(&input[0])) {
        (1, Some(path)) if db.is_null() && nin == 1 => open_database(handle, path),
        (2, Some(sql)) if !db.is_null() && !sql.contains(&0) => {
            run(db, sql, &input[1..], (nout == 2).then_some(&mut result))
        }
        _ => Err(b"invalid database call".to_vec()),
    };
    let ok = status.is_ok();
    if nout != 0 {
        if nout == 2 {
            *output = owned_buf(if ok { result } else { Vec::new() });
        }
        *output.add(nout - 1) = owned_buf(status.err().unwrap_or_default());
    }
    if ok {
        ERR_OK
    } else {
        ERR_FAILED
    }
}

unsafe fn buf_bytes(buf: &ApBuf) -> Option<&[u8]> {
    if buf.len == 0 {
        return Some(&[]);
    }
    if buf.ptr.is_null() || buf.len > c_int::MAX as usize {
        return None;
    }
    Some(slice::from_raw_parts(buf.ptr, buf.len))
}

fn owned_buf(bytes: Vec<u8>) -> ApBuf {
    if bytes.is_empty() {
        return ApBuf {
            ptr: null_mut(),
            len: 0,
        };
    }
    let len = bytes.len();
    ApBuf {
        ptr: Box::into_raw(bytes.into_boxed_slice()).cast(),
        len,
    }
}

unsafe fn open_database(handle: *mut Handle, path: &[u8]) -> Result<(), Vec<u8>> {
    let path = CString::new(path).map_err(|_| b"NUL in database path".to_vec())?;
    // READWRITE | CREATE (the caller may also use :memory:).
    let mut db = null_mut();
    let rc = sqlite3_open_v2(path.as_ptr(), &mut db, 0x02 | 0x04, null());
    if rc == 0 && sqlite3_busy_timeout(db, 30_000) == 0 {
        let token = (&raw mut (*handle).token).cast();
        // SQLITE_UTF8 | SQLITE_INNOCUOUS, matching the runtime Go connection.
        if sqlite3_create_function_v2(
            db,
            c"replica_batch".as_ptr(),
            0,
            1 | 0x20_0000,
            token,
            replica_batch,
            null(),
            null(),
            null(),
        ) == 0
        {
            sqlite3_commit_hook(db, commit, token);
            sqlite3_rollback_hook(db, rollback, token);
            (*handle).db = db;
            return Ok(());
        }
    }
    let error = sqlite_error(db);
    sqlite3_close(db);
    Err(error)
}

unsafe fn sqlite_error(db: *mut Db) -> Vec<u8> {
    if db.is_null() {
        return b"SQLite could not allocate a connection".to_vec();
    }
    CStr::from_ptr(sqlite3_errmsg(db)).to_bytes().to_vec()
}

struct Statement(*mut Stmt);

impl Drop for Statement {
    fn drop(&mut self) {
        unsafe { sqlite3_finalize(self.0) };
    }
}

unsafe fn run(
    db: *mut Db,
    mut sql: &[u8],
    mut args: &[ApBuf],
    mut rows: Option<&mut Vec<u8>>,
) -> Result<(), Vec<u8>> {
    let mut wrote_header = false;
    while !sql.is_empty() {
        let mut stmt = null_mut();
        let mut tail = null();
        let start = sql.as_ptr().cast();
        if sqlite3_prepare_v2(db, start, sql.len() as c_int, &mut stmt, &mut tail) != 0 {
            return Err(sqlite_error(db));
        }
        sql = &sql[tail.offset_from(start) as usize..];
        if stmt.is_null() {
            continue;
        }
        let statement = Statement(stmt);
        let count = sqlite3_bind_parameter_count(stmt) as usize;
        if args.len() < count {
            return Err(b"missing SQL parameters".to_vec());
        }
        for (i, arg) in args[..count].iter().enumerate() {
            bind(db, stmt, i as c_int + 1, arg)?;
        }
        args = &args[count..];

        let columns = sqlite3_column_count(stmt);
        if let Some(output) = rows.as_deref_mut() {
            if wrote_header {
                return Err(b"query requires a single SQL statement".to_vec());
            }
            wrote_header = true;
            output.extend((columns as u32).to_le_bytes());
            for col in 0..columns {
                let name = sqlite3_column_name(stmt, col);
                if name.is_null() {
                    return Err(sqlite_error(db));
                }
                field(output, CStr::from_ptr(name).to_bytes());
            }
        }
        loop {
            match sqlite3_step(stmt) {
                SQLITE_DONE => break,
                SQLITE_ROW => {
                    if let Some(output) = rows.as_deref_mut() {
                        for col in 0..columns {
                            cell(db, stmt, col, output)?;
                        }
                    }
                }
                _ => return Err(sqlite_error(db)),
            }
        }
        drop(statement);
    }
    if !args.is_empty() {
        return Err(b"extra SQL parameters".to_vec());
    }
    Ok(())
}

unsafe fn bind(db: *mut Db, stmt: *mut Stmt, pos: c_int, arg: &ApBuf) -> Result<(), Vec<u8>> {
    let (kind, data) = buf_bytes(arg)
        .and_then(|b| b.split_first())
        .ok_or_else(|| b"missing SQL parameter type".to_vec())?;
    // SQLITE_STATIC: the call keeps every input alive until the statement is finalized.
    let rc = match *kind {
        SQLITE_INTEGER if data.len() == 8 => {
            sqlite3_bind_int64(stmt, pos, i64::from_le_bytes(data.try_into().unwrap()))
        }
        SQLITE_FLOAT if data.len() == 8 => {
            sqlite3_bind_double(stmt, pos, f64::from_le_bytes(data.try_into().unwrap()))
        }
        SQLITE_TEXT => sqlite3_bind_text(stmt, pos, data.as_ptr(), data.len() as c_int, null()),
        SQLITE_BLOB => sqlite3_bind_blob(stmt, pos, data.as_ptr(), data.len() as c_int, null()),
        SQLITE_NULL if data.is_empty() => sqlite3_bind_null(stmt, pos),
        _ => return Err(b"invalid SQL parameter".to_vec()),
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(sqlite_error(db))
    }
}

fn field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

unsafe fn cell(db: *mut Db, stmt: *mut Stmt, col: c_int, out: &mut Vec<u8>) -> Result<(), Vec<u8>> {
    let kind = sqlite3_column_type(stmt, col) as u8;
    out.push(kind);
    match kind {
        SQLITE_INTEGER => field(out, &sqlite3_column_int64(stmt, col).to_le_bytes()),
        SQLITE_FLOAT => field(out, &sqlite3_column_double(stmt, col).to_le_bytes()),
        SQLITE_TEXT | SQLITE_BLOB => {
            let data = if kind == SQLITE_TEXT {
                sqlite3_column_text(stmt, col)
            } else {
                sqlite3_column_blob(stmt, col)
            };
            let len = sqlite3_column_bytes(stmt, col) as usize;
            if data.is_null() && (kind == SQLITE_TEXT || len != 0) {
                return Err(sqlite_error(db));
            }
            field(
                out,
                if len == 0 {
                    &[]
                } else {
                    slice::from_raw_parts(data, len)
                },
            );
        }
        SQLITE_NULL => field(out, &[]),
        _ => return Err(b"invalid SQLite column type".to_vec()),
    }
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_free(buf: ApBuf) {
    if !buf.ptr.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            buf.ptr, buf.len,
        )));
    }
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_close(h: *mut c_void) {
    if !h.is_null() {
        let handle = h.cast::<Handle>();
        sqlite3_close((*handle).db);
        drop(Box::from_raw(handle));
    }
}

#[no_mangle]
pub extern "C" fn ap_db_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(bytes: &[u8]) -> ApBuf {
        ApBuf {
            ptr: bytes.as_ptr().cast_mut(),
            len: bytes.len(),
        }
    }

    #[test]
    fn opens_executes_and_reuses_allocation_free_exec() {
        unsafe {
            let mut abi = ap_abi::info();
            assert_eq!(ap_db_abi(&mut abi), ERR_OK);
            assert_eq!(abi.abi_major, 1);
            let mut handle = null_mut();
            assert_eq!(ap_db_open(&mut handle), ERR_OK);
            let open = input(b":memory:");
            assert_eq!(ap_db_call(handle, 1, &open, 1, null_mut(), 0), ERR_OK);
            let ddl = input(b"CREATE TABLE sample (body BLOB, token TEXT);");
            assert_eq!(ap_db_call(handle, 2, &ddl, 1, null_mut(), 0), ERR_OK);

            let insert = [
                input(b"INSERT INTO sample VALUES (?, replica_batch())"),
                input(&[SQLITE_BLOB, 0, 0xff]),
            ];
            assert_eq!(
                ap_db_call(handle, 2, insert.as_ptr(), 2, null_mut(), 0),
                ERR_OK
            );
            let bytes = ap_mem::alloc_bytes();
            let count = ap_db_alloc_count();
            assert_eq!(
                ap_db_call(handle, 2, insert.as_ptr(), 2, null_mut(), 0),
                ERR_OK
            );
            assert_eq!(ap_mem::alloc_bytes(), bytes);
            assert_eq!(ap_db_alloc_count(), count);

            let query = input(b"SELECT count(DISTINCT token) AS n, body FROM sample");
            let mut output = [owned_buf(Vec::new()), owned_buf(Vec::new())];
            assert_eq!(
                ap_db_call(handle, 2, &query, 1, output.as_mut_ptr(), 2),
                ERR_OK
            );
            let [rows, error] = output;
            assert!(error.ptr.is_null());
            let bytes = buf_bytes(&rows).unwrap();
            // Two columns (n, body), then an integer count and the original blob.
            assert_eq!(&bytes[..17], b"\x02\0\0\0\x01\0\0\0n\x04\0\0\0body");
            assert_eq!(&bytes[17..30], b"\x01\x08\0\0\0\x02\0\0\0\0\0\0\0");
            assert_eq!(&bytes[30..], b"\x04\x02\0\0\0\0\xff");
            ap_db_free(rows);

            let bad = input(b"INSERT INTO missing VALUES (1)");
            let mut error = owned_buf(Vec::new());
            assert_eq!(ap_db_call(handle, 2, &bad, 1, &mut error, 1), ERR_FAILED);
            assert_eq!(buf_bytes(&error).unwrap(), b"no such table: missing");
            ap_db_free(error);
            ap_db_close(handle);
        }
    }
}
