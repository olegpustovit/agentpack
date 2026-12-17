//! ABI v1. Open a handle, then call op 1 with a UTF-8 path and op 2 with SQL.
//! Op 2 takes optional positional parameters after the SQL. Each parameter is
//! a SQLite type byte followed by its data (numbers are little-endian 64-bit).
//! With two outputs, op 2 returns rows in the first and errors in the last.
//! A row result starts with a little-endian u32 column count and length-prefixed
//! names, followed by cells (type byte, u32 length, data). With one output,
//! op 2 discards rows and only returns errors. Capability bit 0 adds:
//! op 1 optional open flags, op 3 exec (row ID and changes), op 4 prepare,
//! op 5 bind (and optionally execute), op 6 step, op 7 reset, op 8 finalize,
//! op 9 autocommit. Runtime errors prefix the SQLite extended code as i32.
//! Capability bit 1 adds typed state and replication read statements (ops 10–18).
//! Capability bit 2 adds typed replication writes (ops 19–31), inside a transaction.
//! Capability bit 3 adds migration ranges (op 32) on the current transaction.
//! Capability bit 4 adds capture installation (op 33) on the current transaction.
//! Capability bit 5 adds the field conflict decision exported as ap_db_field_conflict.
//! Capability bit 6 adds the owner handoff decision exported as ap_db_session_owner.
//! Capability bit 7 adds ordered migration policy scripts (op 34) on the current transaction.
//! Capability bit 8 adds archive journal apply (op 35).
//! Capability bit 9 adds deferred replay completion (op 36).
//! Capability bit 10 adds conversation event apply (op 37).
//! Capability bit 11 adds atomic replicated field mutations (op 38).
//! Capability bit 12 adds fresh bootstrap (op 39) on a writable handle.
//! Capability bit 13 adds SQL-free conversation event apply (op 40).
//! Capability bit 14 adds deferred replay queue and relay reconciliation (ops 41–42).
//! Capability bit 15 adds persistence for a reserved incoming batch (op 43).
//! Capability bit 16 adds replication page finalization (op 44).
//! Capability bit 17 adds replication page transaction control (op 45).
//! Capability bit 18 adds peer acknowledgement and tombstone collection (op 46).
//! Capability bit 19 adds SQL-free archive journal apply (op 47).
//! Capability bit 20 adds SQL-free replicated field mutations (op 48).
//! Capability bit 21 adds stored field conflict arbitration (op 49).
//! Capability bit 22 adds stored session ownership arbitration (op 50).
//! Capability bit 23 adds stored Crew thread ownership arbitration (op 51).
//! Capability bit 24 adds the legacy account incarnation lookup (op 52).
//! Capability bit 25 adds archive replication reads (ops 53–55).
//! Capability bit 26 adds Crew memory conflict arbitration (op 56).
//! Capability bit 27 adds replication batch transaction control (op 57).
//! Capability bit 28 adds the empty origin page probe (op 58).
//! Capability bit 29 adds ap_db_call_borrowed, with results valid until the next
//! call on the same handle. Copy what you need and do not call ap_db_free.
//! Handles are used serially except for the atomic cancellation flag.

#[cfg(test)]
mod allocations;
mod conflict;
mod migrations;
mod replication;

use ap_abi::output::{publish, reclaim, Output};
use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

thread_local! {
    static RESULT: Output = const { Output::new() };
    static PATH: Output = const { Output::new() };
}

#[no_mangle]
pub extern "C" fn ap_db_alloc_count() -> u64 {
    #[cfg(test)]
    return ap_mem::thread_counts().0;
    #[cfg(not(test))]
    ap_mem::alloc_count()
}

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
    fn sqlite3_db_readonly(db: *mut Db, name: *const c_char) -> c_int;
    fn sqlite3_busy_timeout(db: *mut Db, milliseconds: c_int) -> c_int;
    fn ap_sqlite_interruptible_busy(db: *mut Db);
    fn sqlite3_progress_handler(
        db: *mut Db,
        ops: c_int,
        call: unsafe extern "C" fn(*mut c_void) -> c_int,
        data: *mut c_void,
    );
    fn sqlite3_extended_errcode(db: *mut Db) -> c_int;
    fn sqlite3_get_autocommit(db: *mut Db) -> c_int;
    fn sqlite3_last_insert_rowid(db: *mut Db) -> i64;
    fn sqlite3_set_last_insert_rowid(db: *mut Db, id: i64);
    fn sqlite3_changes64(db: *mut Db) -> i64;
    fn sqlite3_reset(stmt: *mut Stmt) -> c_int;
    fn sqlite3_clear_bindings(stmt: *mut Stmt) -> c_int;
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
    canceled: AtomicBool,
    field_reset_sql: Vec<u8>,
    result: Vec<u8>,
    statements: Vec<Option<(Statement, bool)>>,
    field_schemas: replication::FieldSchemas,
    page: replication::PageTransaction,
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_cancel(h: *mut c_void, canceled: u8) {
    (*h.cast::<Handle>())
        .canceled
        .store(canceled != 0, Ordering::Relaxed);
}

unsafe extern "C" fn canceled(data: *mut c_void) -> c_int {
    (*data.cast::<AtomicBool>()).load(Ordering::Relaxed) as c_int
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
    (*out).abi_minor = 19;
    (*out).caps = 0x3fffffff;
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
        canceled: AtomicBool::new(false),
        field_reset_sql: Vec::new(),
        result: Vec::new(),
        statements: Vec::new(),
        field_schemas: replication::FieldSchemas::default(),
        page: replication::PageTransaction::Idle,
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
    call(h, op, input, nin, output, nout, false)
}

/// The buffers are owned by the handle until the next call or close.
#[no_mangle]
pub unsafe extern "C" fn ap_db_call_borrowed(
    h: *mut c_void,
    op: u32,
    input: *const ApBuf,
    nin: usize,
    output: *mut ApBuf,
    nout: usize,
) -> i32 {
    call(h, op, input, nin, output, nout, true)
}

unsafe fn call(
    h: *mut c_void,
    op: u32,
    input: *const ApBuf,
    nin: usize,
    output: *mut ApBuf,
    nout: usize,
    borrowed: bool,
) -> i32 {
    let typed_sql = replication::statement(op);
    if !(1..=9).contains(&op) && !matches!(op, 32..=51 | 57) && typed_sql.is_none() {
        return ERR_UNSUPPORTED;
    }
    if h.is_null() || input.is_null() || nin == 0 || (nout != 0 && output.is_null()) || nout > 2 {
        return ERR_FAILED;
    }
    let handle = h.cast::<Handle>();
    let db = (*handle).db;
    let input = slice::from_raw_parts(input, nin);
    let mut result = if borrowed {
        std::mem::take(&mut (*handle).result)
    } else {
        RESULT.with(Output::take)
    };
    result.fill(0);
    result.clear();
    // Raw SQL can replace a schema and restore its version within a transaction.
    if matches!(op, 2 | 3 | 32..=35 | 37..=39) {
        (*handle).field_schemas.invalidate();
    }
    if !db.is_null() {
        ap_sqlite_interruptible_busy(db);
    }
    let status = match (op, buf_bytes(&input[0])) {
        (1, Some(path)) if db.is_null() && matches!(nin, 1 | 2) => {
            match (nin, input.get(1).and_then(|b| buf_bytes(b))) {
                (1, _) => open_database(handle, path, 0x02 | 0x04),
                (2, Some([mode @ (1 | 2)])) => open_database(handle, path, *mode as c_int),
                _ => Err(b"invalid database open mode".to_vec()),
            }
        }
        (2, Some(sql)) if !db.is_null() && !sql.contains(&0) => {
            run(db, sql, &input[1..], (nout == 2).then_some(&mut result))
        }
        (3, Some(sql)) if !db.is_null() && !sql.contains(&0) => {
            sqlite3_set_last_insert_rowid(db, 0);
            let status = run(db, sql, &input[1..], None);
            if status.is_ok() {
                exec_result(db, &mut result);
            }
            status
        }
        (4..=9, Some(payload)) if !db.is_null() => {
            statement_op(handle, op, payload, &input[1..], &mut result)
        }
        (32, Some(version)) if !db.is_null() => migrations::apply(db, version, &input[1..]),
        (33, Some([])) if !db.is_null() => migrations::capture(db, &input[1..]),
        (34, Some([])) if !db.is_null() => migrations::policy(db, &input[1..]),
        (35, Some(mode)) if !db.is_null() && nin == 5 => match buf_bytes(&input[1]) {
            Some(insert) => archive_journal(db, mode, insert, &input[2..], &mut result),
            None => Err(b"missing archive insert SQL".to_vec()),
        },
        (36, Some([])) if !db.is_null() => replication::complete_replay(db, &input[1..]),
        (37, Some(decision)) if !db.is_null() => {
            replication::apply_event(db, decision, &input[1..], &mut result)
        }
        (38, Some(sql)) if !db.is_null() && !sql.contains(&0) && nout == 2 => {
            replication::apply_field(
                db,
                sql,
                &input[1..],
                &mut (*handle).field_reset_sql,
                &mut result,
            )
        }
        (39, Some([])) if !db.is_null() && nin == 1 && nout == 1 => {
            migrations::bootstrap(db, migrations::BOOTSTRAP_POLICY)
        }
        (40, Some(mode)) if !db.is_null() && nout == 2 => {
            replication::apply_typed_event(db, mode, &input[1..], &mut result)
        }
        (42, Some([])) if !db.is_null() && nout == 1 => {
            replication::reconcile_replay(db, &input[1..])
        }
        (43, Some([])) if !db.is_null() && nout == 1 => replication::persist_batch(db, &input[1..]),
        (44, Some([])) if !db.is_null() && nout == 1 => {
            replication::finish_page(db, &mut (*handle).page, &input[1..])
        }
        (45, Some(action)) if !db.is_null() && nin == 1 && nout == 1 => {
            if action == b"ROLLBACK" {
                (*handle).field_schemas.invalidate();
            }
            (*handle).page.control(db, action)
        }
        (46, Some([])) if !db.is_null() && nout == 1 => {
            replication::collect_tombstones(db, &input[1..])
        }
        (47, Some([])) if !db.is_null() && nin == 4 && nout == 2 => {
            let args = &input[1..];
            if args.iter().all(|arg| {
                arg.len <= c_int::MAX as usize && matches!(buf_bytes(arg), Some([SQLITE_TEXT, ..]))
            }) {
                archive_journal(
                    db,
                    replication::statement(19).unwrap().as_bytes(),
                    replication::ARCHIVE_JOURNAL_INSERT,
                    args,
                    &mut result,
                )
            } else {
                Err(b"archive journal requires three text parameters".to_vec())
            }
        }
        (48, Some(mode)) if !db.is_null() && nout == 2 => replication::apply_typed_field(
            db,
            mode,
            &input[1..],
            &(*handle).page,
            &mut (*handle).field_schemas,
            &mut (*handle).field_reset_sql,
            &mut result,
        ),
        (49, Some([])) if !db.is_null() && nout == 2 => {
            replication::resolve_field_conflict(db, &input[1..], &mut result)
        }
        (50, Some([])) if !db.is_null() && nout == 2 => {
            replication::resolve_session_owner(db, &input[1..], &mut result)
        }
        (51, Some([])) if !db.is_null() && nout == 2 => {
            replication::resolve_crew_thread_owner(db, &input[1..], &mut result)
        }
        (57, Some(action)) if !db.is_null() && nout == 1 => {
            if action == b"ROLLBACK" {
                (*handle).field_schemas.invalidate();
            }
            (*handle).page.control_batch(db, action, &input[1..])
        }
        (_, Some([])) if !db.is_null() && typed_sql.is_some() => {
            if op >= 19 && op != 58 && sqlite3_get_autocommit(db) != 0 {
                Err(b"typed apply requires a transaction".to_vec())
            } else {
                statement_op(handle, op, typed_sql.unwrap().as_bytes(), &[], &mut result)
            }
        }
        _ => Err(b"invalid database call".to_vec()),
    };
    let mut status_code = ERR_OK;
    if let Err(message) = status {
        status_code = ERR_FAILED;
        if !db.is_null() && sqlite3_get_autocommit(db) != 0 {
            (*handle).field_schemas.invalidate();
        }
        result.clear();
        if nout != 0 {
            if op >= 3 && !db.is_null() {
                result.extend(sqlite3_extended_errcode(db).to_le_bytes());
            }
            result.extend(message);
        }
    }
    if nout != 0 {
        let empty = ApBuf {
            ptr: null_mut(),
            len: 0,
        };
        *output = ApBuf { ..empty };
        *output.add(nout - 1) = empty;
        let slot = if status_code != ERR_OK { nout - 1 } else { 0 };
        if !result.is_empty() && (status_code != ERR_OK || nout == 2) {
            *output.add(slot) = if borrowed {
                ApBuf {
                    ptr: result.as_mut_ptr(),
                    len: result.len(),
                }
            } else {
                publish(std::mem::take(&mut result))
            };
        }
        if borrowed {
            (*handle).result = result;
        } else {
            result.fill(0);
            RESULT.with(|slot| slot.recycle(result));
        }
    }
    status_code
}

unsafe fn archive_journal(
    db: *mut Db,
    mode: &[u8],
    insert: &[u8],
    input: &[ApBuf],
    result: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    if sqlite3_get_autocommit(db) != 0 {
        return Err(b"archive journal requires a transaction".to_vec());
    }
    let apply = |value: u8| {
        let param = [SQLITE_INTEGER, value, 0, 0, 0, 0, 0, 0, 0];
        run(
            db,
            mode,
            &[ApBuf {
                ptr: param.as_ptr() as *mut u8,
                len: param.len(),
            }],
            None,
        )
    };
    apply(0)?;
    sqlite3_set_last_insert_rowid(db, 0);
    run(db, insert, input, None)?;
    exec_result(db, result);
    apply(1)
}

unsafe fn exec_result(db: *mut Db, out: &mut Vec<u8>) {
    out.reserve_exact(16);
    out.extend(sqlite3_last_insert_rowid(db).to_le_bytes());
    out.extend(sqlite3_changes64(db).to_le_bytes());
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

#[cfg(test)]
fn owned_buf(bytes: Vec<u8>) -> ApBuf {
    if bytes.is_empty() {
        return ApBuf {
            ptr: null_mut(),
            len: 0,
        };
    }
    publish(bytes)
}

unsafe fn open_database(handle: *mut Handle, path: &[u8], flags: c_int) -> Result<(), Vec<u8>> {
    if path.contains(&0) {
        return Err(b"NUL in database path".to_vec());
    }
    let mut path_storage = PATH.with(Output::take);
    path_storage.extend_from_slice(path);
    path_storage.push(0);
    // READWRITE | CREATE (the caller may also use :memory:).
    let mut db = null_mut();
    let rc = sqlite3_open_v2(path_storage.as_ptr().cast(), &mut db, flags, null());
    PATH.with(|slot| slot.recycle(path_storage));
    if rc == 0 && sqlite3_busy_timeout(db, 30_000) == 0 {
        sqlite3_progress_handler(db, 1000, canceled, (&raw mut (*handle).canceled).cast());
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

// IDs are local to the connection. A slot can be reused after finalization.
unsafe fn statement_op(
    handle: *mut Handle,
    op: u32,
    payload: &[u8],
    args: &[ApBuf],
    out: &mut Vec<u8>,
) -> Result<(), Vec<u8>> {
    let db = (*handle).db;
    if op == 9 {
        out.push(sqlite3_get_autocommit(db) as u8);
        return Ok(());
    }
    let statements = &mut (*handle).statements;
    if op == 4 || op >= 10 {
        let generic = op == 4;
        if generic {
            (*handle).field_schemas.invalidate();
        }
        if payload.contains(&0) {
            return Err(b"NUL in SQL".to_vec());
        }
        let mut stmt = null_mut();
        let mut tail = null();
        let start = payload.as_ptr().cast();
        if sqlite3_prepare_v2(db, start, payload.len() as c_int, &mut stmt, &mut tail) != 0 {
            return Err(sqlite_error(db));
        }
        let statement = Statement(stmt);
        if stmt.is_null()
            || !payload[tail.offset_from(start) as usize..]
                .iter()
                .all(u8::is_ascii_whitespace)
        {
            return Err(b"prepare requires a single SQL statement".to_vec());
        }
        let slot = statements
            .iter()
            .position(Option::is_none)
            .unwrap_or(statements.len());
        let columns = sqlite3_column_count(stmt);
        let mut header_len = 12;
        for col in 0..columns {
            let name = sqlite3_column_name(stmt, col);
            if name.is_null() {
                return Err(sqlite_error(db));
            }
            header_len += 4 + CStr::from_ptr(name).to_bytes().len();
        }
        out.reserve_exact(header_len);
        out.extend((slot as u32).to_le_bytes());
        out.extend((sqlite3_bind_parameter_count(stmt) as u32).to_le_bytes());
        out.extend((columns as u32).to_le_bytes());
        for col in 0..columns {
            let name = sqlite3_column_name(stmt, col);
            field(out, CStr::from_ptr(name).to_bytes());
        }
        let prepared = Some((statement, generic));
        if slot == statements.len() {
            statements.push(prepared);
        } else {
            statements[slot] = prepared;
        }
        return Ok(());
    }
    let id = payload
        .get(..4)
        .ok_or_else(|| b"missing statement ID".to_vec())?;
    let slot = u32::from_le_bytes(id.try_into().unwrap()) as usize;
    let statement = statements
        .get_mut(slot)
        .filter(|s| s.is_some())
        .ok_or_else(|| b"unknown statement ID".to_vec())?;
    let (stmt, generic) = statement.as_ref().unwrap();
    let stmt = stmt.0;
    if *generic && (op == 6 || (op == 5 && payload.get(4) == Some(&1))) {
        (*handle).field_schemas.invalidate();
    }
    match op {
        5 => {
            if args.len() != sqlite3_bind_parameter_count(stmt) as usize {
                return Err(b"incorrect SQL parameter count".to_vec());
            }
            for (i, arg) in args.iter().enumerate() {
                bind(db, stmt, i as c_int + 1, arg, true)?;
            }
            if payload.get(4) == Some(&1) {
                sqlite3_set_last_insert_rowid(db, 0);
                loop {
                    match sqlite3_step(stmt) {
                        SQLITE_DONE => break,
                        SQLITE_ROW => (),
                        _ => return Err(sqlite_error(db)),
                    }
                }
                exec_result(db, out);
            }
        }
        6 => match sqlite3_step(stmt) {
            SQLITE_DONE => (),
            SQLITE_ROW => {
                let columns = sqlite3_column_count(stmt);
                if columns == 1 && sqlite3_column_type(stmt, 0) == SQLITE_INTEGER.into() {
                    // Row flag, cell type, payload length and integer payload.
                    out.reserve_exact(1 + 1 + size_of::<u32>() + size_of::<i64>());
                }
                out.push(1);
                for col in 0..columns {
                    cell(db, stmt, col, out)?;
                }
            }
            _ => return Err(sqlite_error(db)),
        },
        7 => {
            let rc = sqlite3_reset(stmt);
            if rc != 0 {
                let error = sqlite_error(db);
                sqlite3_clear_bindings(stmt);
                return Err(error);
            }
            sqlite3_clear_bindings(stmt);
        }
        8 => {
            statement.take();
        }
        _ => unreachable!(),
    }
    Ok(())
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
            bind(db, stmt, i as c_int + 1, arg, false)?;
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

unsafe fn bind(
    db: *mut Db,
    stmt: *mut Stmt,
    pos: c_int,
    arg: &ApBuf,
    copy: bool,
) -> Result<(), Vec<u8>> {
    let (kind, data) = buf_bytes(arg)
        .and_then(|b| b.split_first())
        .ok_or_else(|| b"missing SQL parameter type".to_vec())?;
    // A prepared statement outlives the input buffers, which belong to Go.
    let drop = if copy {
        usize::MAX as *const c_void
    } else {
        null()
    };
    let rc = match *kind {
        SQLITE_INTEGER if data.len() == 8 => {
            sqlite3_bind_int64(stmt, pos, i64::from_le_bytes(data.try_into().unwrap()))
        }
        SQLITE_FLOAT if data.len() == 8 => {
            sqlite3_bind_double(stmt, pos, f64::from_le_bytes(data.try_into().unwrap()))
        }
        SQLITE_TEXT => sqlite3_bind_text(stmt, pos, data.as_ptr(), data.len() as c_int, drop),
        SQLITE_BLOB => sqlite3_bind_blob(stmt, pos, data.as_ptr(), data.len() as c_int, drop),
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
        let mut bytes = reclaim(buf);
        bytes.fill(0);
        let _ = RESULT.try_with(|slot| slot.recycle(bytes));
    }
}

#[no_mangle]
pub unsafe extern "C" fn ap_db_close(h: *mut c_void) {
    if !h.is_null() {
        let handle = h.cast::<Handle>();
        (*handle).statements.clear();
        sqlite3_close((*handle).db);
        drop(Box::from_raw(handle));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn input(bytes: &[u8]) -> ApBuf {
        ApBuf {
            ptr: bytes.as_ptr().cast_mut(),
            len: bytes.len(),
        }
    }

    #[test]
    fn opens_executes_and_reuses_allocation_free_exec() {
        let _sqlite = allocations::SQLITE_TEST.lock().unwrap();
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
            let (count, bytes) = allocations::measure_rust(|| {
                assert_eq!(
                    ap_db_call(handle, 2, insert.as_ptr(), 2, null_mut(), 0),
                    ERR_OK
                );
            });
            assert_eq!((count, bytes), (0, 0));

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
