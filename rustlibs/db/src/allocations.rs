use super::tests::input;
use super::*;
use std::cell::Cell;
use std::mem::MaybeUninit;
use std::sync::{Mutex, OnceLock};

thread_local! {
    static SQLITE_COUNTS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

pub(super) static SQLITE_TEST: Mutex<()> = Mutex::new(());

pub(super) fn measure_rust(work: impl FnOnce()) -> (u64, u64) {
    let (before_calls, before_bytes) = ap_mem::thread_counts();
    work();
    let (after_calls, after_bytes) = ap_mem::thread_counts();
    (after_calls - before_calls, after_bytes - before_bytes)
}

extern "C" {
    fn sqlite3_status64(op: c_int, current: *mut i64, high: *mut i64, reset: c_int) -> c_int;
    fn sqlite3_shutdown() -> c_int;
    fn sqlite3_config(op: c_int, ...) -> c_int;
}

type Malloc = unsafe extern "C" fn(c_int) -> *mut c_void;
type Realloc = unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void;

#[repr(C)]
struct SqliteAllocator {
    malloc: Malloc,
    free: unsafe extern "C" fn(*mut c_void),
    realloc: Realloc,
    size: unsafe extern "C" fn(*mut c_void) -> c_int,
    roundup: unsafe extern "C" fn(c_int) -> c_int,
    init: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    shutdown: Option<unsafe extern "C" fn(*mut c_void)>,
    app: *mut c_void,
}

static SQLITE_ALLOCATOR: OnceLock<(Malloc, Realloc)> = OnceLock::new();

fn count_sqlite_allocation(ptr: *mut c_void, bytes: c_int) -> *mut c_void {
    if !ptr.is_null() {
        let _ = SQLITE_COUNTS.try_with(|counts| {
            let (calls, total) = counts.get();
            counts.set((calls + 1, total + bytes as u64));
        });
    }
    ptr
}

unsafe extern "C" fn sqlite_counted_malloc(bytes: c_int) -> *mut c_void {
    count_sqlite_allocation((SQLITE_ALLOCATOR.get().unwrap().0)(bytes), bytes)
}

unsafe extern "C" fn sqlite_counted_realloc(ptr: *mut c_void, bytes: c_int) -> *mut c_void {
    count_sqlite_allocation((SQLITE_ALLOCATOR.get().unwrap().1)(ptr, bytes), bytes)
}

// Every SQLite unit test holds SQLITE_TEST, so no handle is live at shutdown.
unsafe fn install_sqlite_counter() {
    const SQLITE_CONFIG_MALLOC: c_int = 4;
    const SQLITE_CONFIG_GETMALLOC: c_int = 5;
    if SQLITE_ALLOCATOR.get().is_none() {
        assert_eq!(sqlite3_shutdown(), 0);
        const SQLITE_CONFIG_MEMSTATUS: c_int = 9;
        assert_eq!(sqlite3_config(SQLITE_CONFIG_MEMSTATUS, 1 as c_int), 0);
        let mut methods = MaybeUninit::<SqliteAllocator>::uninit();
        assert_eq!(
            sqlite3_config(SQLITE_CONFIG_GETMALLOC, methods.as_mut_ptr()),
            0
        );
        let mut methods = methods.assume_init();
        SQLITE_ALLOCATOR
            .set((methods.malloc, methods.realloc))
            .unwrap();
        methods.malloc = sqlite_counted_malloc;
        methods.realloc = sqlite_counted_realloc;
        assert_eq!(
            sqlite3_config(SQLITE_CONFIG_MALLOC, &methods as *const SqliteAllocator),
            0
        );
    }
}

fn sqlite_memory(reset: bool) -> (i64, i64) {
    // SQLITE_STATUS_MEMORY_USED counts live bytes routed through SQLite's heap allocator.
    let (mut current, mut high) = (0, 0);
    assert_eq!(
        unsafe { sqlite3_status64(0, &mut current, &mut high, reset.into()) },
        0
    );
    (current, high)
}

unsafe fn call(handle: *mut c_void, op: u32, args: &[ApBuf], verify: impl FnOnce(&[u8])) {
    let mut output = [input(&[]), input(&[])];
    let status = ap_db_call_borrowed(
        handle,
        op,
        args.as_ptr(),
        args.len(),
        output.as_mut_ptr(),
        2,
    );
    assert_eq!(
        status,
        ERR_OK,
        "{}",
        String::from_utf8_lossy(buf_bytes(&output[1]).unwrap())
    );
    verify(buf_bytes(&output[0]).unwrap());
}

fn sample(label: &str, work: impl FnOnce()) -> (u64, u64) {
    let (before, _) = sqlite_memory(true);
    let (sqlite_calls, sqlite_bytes) = SQLITE_COUNTS.get();
    let (calls, bytes) = measure_rust(work);
    let (after_calls, after_bytes) = SQLITE_COUNTS.get();
    let (after, peak) = sqlite_memory(false);
    println!(
        "{label}: Rust {calls} allocs / {bytes} B, SQLite {} allocs / {} B, peak +{} B, net {:+} B",
        after_calls - sqlite_calls,
        after_bytes - sqlite_bytes,
        peak - before,
        after - before
    );
    (calls, bytes)
}

#[test]
fn connection_creation_allocation_budget() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe { install_sqlite_counter() };
    let open = || unsafe {
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        call_void(handle, 1, &[input(b":memory:")]);
        ap_db_close(handle);
    };
    open();
    // The calling thread reuses the NUL-terminated path. Only the handle is new.
    let (calls, bytes) = sample("open and close a connection", open);
    assert!(
        calls <= 1 && bytes <= 176,
        "new DB handle: {calls} allocs / {bytes} B"
    );
}

#[test]
fn warm_statement_and_replication_allocations() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
        install_sqlite_counter();
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        let empty = [input(&[])];
        call(handle, 1, &[input(b":memory:")], |_| {});
        let sql = |sql: &[u8]| {
            assert_eq!(ap_db_call(handle, 2, &input(sql), 1, null_mut(), 0), ERR_OK);
        };
        sql(include_bytes!(
            "../migrations/0059_origin_log.sql"
        ));
        let init = b"INSERT INTO sync_meta(id,site) VALUES(1,zeroblob(16));
             INSERT INTO sync_batches(origin,seq) VALUES (zeroblob(16),1);
             INSERT INTO sync_log(batch,\"table\",pk,\"column\",value,hlc,node,op)
             VALUES(1,'sessions',X'5B226964225D','title','example',1,'node','insert'); BEGIN IMMEDIATE;";
        sql(init);
        let discard = || sql(b"SELECT 1");
        discard();
        assert_eq!(
            sample("generic SQL execution without output", discard),
            (0, 0)
        );
        let stmt = |op, args: &[ApBuf]| {
            let mut id = [0; 4];
            call(handle, op, args, |out| id.copy_from_slice(&out[..4]));
            id
        };
        let finalize = |id: &[u8]| call(handle, 8, &[input(id)], |out| assert!(out.is_empty()));
        let reset = |id: &[u8]| call(handle, 7, &[input(id)], |out| assert!(out.is_empty()));
        let integer = [SQLITE_INTEGER, 1, 0, 0, 0, 0, 0, 0, 0];
        let origin = [SQLITE_BLOB, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let bind_read = |id: &[u8]| {
            call(
                handle,
                5,
                &[
                    input(id),
                    input(&origin),
                    input(&integer),
                    input(&[SQLITE_NULL]),
                    input(&[SQLITE_NULL]),
                ],
                |out| assert!(out.is_empty()),
            )
        };
        let generic = || {
            let id = stmt(4, &[input(b"SELECT 1 AS n")]);
            finalize(&id);
        };
        generic();
        assert_eq!(
            sample("generic prepare/finalize with reused slot", generic),
            (0, 0)
        );
        let id = stmt(4, &[input(b"SELECT 1 AS n")]);
        let generic_row = || {
            call(handle, 5, &[input(&id)], |out| assert!(out.is_empty()));
            call(handle, 6, &[input(&id)], |out| {
                assert_eq!(out, b"\x01\x01\x08\0\0\0\x01\0\0\0\0\0\0\0")
            });
            call(handle, 6, &[input(&id)], |out| assert!(out.is_empty()));
            reset(&id);
        };
        generic_row();
        assert_eq!(
            sample("cached SELECT bind/row/done/reset", generic_row),
            (0, 0)
        );
        let cached_bind_reset = || {
            call(handle, 5, &[input(&id)], |out| assert!(out.is_empty()));
            reset(&id);
        };
        assert_eq!(
            sample("cached SELECT bind/reset without output", cached_bind_reset),
            (0, 0)
        );
        finalize(&id);
        let page = || {
            let id = stmt(17, &empty);
            bind_read(&id);
            call(handle, 6, &[input(&id)], |out| {
                assert_eq!(out.first(), Some(&1));
                assert!(out.windows(7).any(|w| w == b"example"));
            });
            call(handle, 6, &[input(&id)], |out| assert!(out.is_empty()));
            reset(&id);
            finalize(&id);
        };
        page();
        assert_eq!(
            sample("typed origin batch read (17) with one row", page),
            (0, 0)
        );
        let apply = || {
            let id = stmt(25, &empty);
            let id_with_exec = [id[0], id[1], id[2], id[3], 1];
            call(handle, 5, &[input(&id_with_exec), input(&integer)], |out| {
                assert_eq!(&out[8..], &1i64.to_le_bytes());
            });
            reset(&id);
            finalize(&id);
        };
        apply();
        assert_eq!(sample("typed apply HLC merge (25)", apply), (0, 0));
        let id = stmt(21, &empty);
        let id_with_exec = [id[0], id[1], id[2], id[3], 1];
        let mut body = [b'x'; 4097];
        body[0] = SQLITE_TEXT;
        let append = || {
            call(
                handle,
                5,
                &[
                    input(&id_with_exec),
                    input(&integer),
                    input(b"\x03sessions"),
                    input(b"\x04[\"id\"]"),
                    input(b"\x03title"),
                    input(&body),
                    input(&integer),
                    input(b"\x03node"),
                    input(b"\x03"),
                    input(&integer),
                    input(b"\x03insert"),
                ],
                |out| assert_eq!(&out[8..], &1i64.to_le_bytes()),
            );
            reset(&id);
        };
        append();
        assert_eq!(
            sample("cached typed apply log append (21), 4 KiB body", append),
            (0, 0)
        );
        finalize(&id);
        let exec = || {
            call(
                handle,
                3,
                &[input(b"UPDATE sync_meta SET hlc=hlc WHERE id=1")],
                |out| assert_eq!(&out[8..], &1i64.to_le_bytes()),
            )
        };
        exec();
        assert_eq!(sample("generic exec with result", exec), (0, 0));
        sql(b"CREATE TABLE registry_example(id TEXT PRIMARY KEY, body TEXT, label TEXT);");
        let table = b"\x03registry_example";
        let pk = b"\x04[\"id\"]";
        let key = b"\x03id";
        let node = b"\x03node";
        let zero = [SQLITE_INTEGER, 0, 0, 0, 0, 0, 0, 0, 0];
        let put = || {
            call(handle, 38, &[
                input(b"INSERT INTO registry_example(id,body) VALUES (?,?) ON CONFLICT DO UPDATE SET body=excluded.body"),
                input(table), input(pk), input(b"\x03body"),
                input(&integer), input(node), input(&origin),
                input(&integer), input(&zero), input(&zero),
                input(key), input(&body),
            ], |out| assert!(out.is_empty()));
        };
        let delete = || {
            call(
                handle,
                38,
                &[
                    input(b"DELETE FROM registry_example WHERE id=?"),
                    input(table),
                    input(pk),
                    input(b"\x03-1"),
                    input(&integer),
                    input(node),
                    input(&origin),
                    input(&integer),
                    input(&zero),
                    input(&integer),
                    input(b"\x03UPDATE registry_example SET "),
                    input(b"\x03 WHERE id=?"),
                    input(&zero),
                    input(&integer),
                    input(&integer),
                    input(node),
                    input(key),
                    input(b"\x03body"),
                    input(b"\x03body=NULL"),
                ],
                |out| assert!(out.is_empty()),
            );
        };
        put();
        delete();
        assert_eq!(
            sample("field upsert with registry version (38)", put),
            (0, 0)
        );
        assert_eq!(
            sample("field delete with registry version (38)", delete),
            (0, 0)
        );
        put();
        sql(
            br#"INSERT INTO field_clock("table",pk,"column",hlc,node,origin,version)
            VALUES ('registry_example',X'5B226964225D','label',2,'node',zeroblob(16),1)"#,
        );
        sample("first field delete preserving newer fields (38)", delete);
        put();
        assert_eq!(
            sample("warm field delete preserving newer fields (38)", delete),
            (0, 0)
        );
        sql(b"ROLLBACK");
        ap_db_close(handle);
    }
}

unsafe fn call_void(handle: *mut c_void, op: u32, args: &[ApBuf]) {
    let mut error = input(&[]);
    let status = ap_db_call_borrowed(handle, op, args.as_ptr(), args.len(), &mut error, 1);
    assert_eq!(
        status,
        ERR_OK,
        "{}",
        String::from_utf8_lossy(buf_bytes(&error).unwrap())
    );
}

#[test]
fn warm_apply_operations() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
        install_sqlite_counter();
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        let sql = |sql: &[u8]| call_void(handle, 2, &[input(sql)]);
        call_void(handle, 1, &[input(b":memory:")]);
        let bootstrap = || call_void(handle, 39, &[input(b"")]);
        bootstrap();
        assert_eq!(
            sample("bootstrap on current schema (39)", bootstrap),
            (0, 0)
        );
        let void = |op, args: &[ApBuf]| call_void(handle, op, args);
        let begin = || void(45, &[input(b"BEGIN")]);
        let rollback = || void(45, &[input(b"ROLLBACK")]);
        let null = [SQLITE_NULL];
        let integer = |n: u8| [SQLITE_INTEGER, n, 0, 0, 0, 0, 0, 0, 0];
        let one = integer(1);
        let two = integer(2);
        let zero = integer(0);
        let remote = [SQLITE_BLOB, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let complete = [input(b""), input(&one), input(&remote), input(&two)];
        let page = || {
            begin();
            void(44, &complete);
            void(45, &[input(b"COMMIT")]);
        };
        let warm = |name, expected, work: &dyn Fn()| {
            work();
            assert_eq!(sample(name, work), expected, "{name}");
        };
        warm("empty page begin/finalize/commit (45/44/45)", (0, 0), &page);
        let query = || {
            call(handle, 2, &[input(b"SELECT 1 AS n")], |out| {
                assert_eq!(
                    out,
                    b"\x01\0\0\0\x01\0\0\0n\x01\x08\0\0\0\x01\0\0\0\0\0\0\0"
                );
            });
            call(handle, 9, &[input(b"")], |out| assert_eq!(out, &[1]));
        };
        warm("generic query and autocommit (2/9)", (0, 0), &query);
        let schema_scripts = || {
            sql(b"BEGIN IMMEDIATE");
            let version = 68u32.to_le_bytes();
            let statement = input(b"CREATE TABLE IF NOT EXISTS warm_schema (n)");
            void(
                32,
                &[
                    input(&version),
                    input(b"migrations/0069_test.sql"),
                    statement,
                ],
            );
            void(33, &[input(b""), input(b"warm_schema"), input(b"SELECT 1")]);
            void(34, &[input(b""), input(b"warm policy"), input(b"SELECT 1")]);
            sql(b"ROLLBACK");
        };
        warm(
            "numbered, capture, and policy scripts (32/33/34)",
            (0, 0),
            &schema_scripts,
        );
        begin();
        for op in (10..=31).chain([41, 52, 53, 54, 55, 56, 58]) {
            let prepare = || {
                let mut id = [0; 4];
                call(handle, op, &[input(b"")], |out| {
                    id.copy_from_slice(&out[..4])
                });
                void(8, &[input(&id)]);
            };
            prepare();
            assert_eq!(measure_rust(prepare), (0, 0), "typed prepare {op}");
        }
        let batch = || {
            void(57, &[input(b"BEGIN")]);
            void(57, &[input(b"RELEASE"), input(&two)]);
        };
        warm("batch savepoint and HLC release (57)", (0, 0), &batch);
        sql(b"INSERT INTO sync_batches(id,origin,seq) VALUES (10,X'09000000000000000000000000000000',1);
              INSERT INTO sessions(id,node_id) VALUES ('chat','node');");
        let ten = integer(10);
        let key = b"\x04[\"setting\"]";
        let table = b"\x03mesh_settings";
        let field = b"\x03value";
        let node = b"\x03node";
        let put_args = [
            input(b"put"),
            input(table),
            input(key),
            input(field),
            input(&two),
            input(node),
            input(&remote),
            input(&ten),
            input(&zero),
            input(b"\x03setting"),
            input(b"\x03new"),
        ];
        let put = || call(handle, 48, &put_args, |out| assert!(out.is_empty()));
        warm("typed field put with warm schema (48)", (0, 0), &put);
        let delete = || {
            call(
                handle,
                48,
                &[
                    input(b"delete"),
                    input(table),
                    input(key),
                    input(b"\x03-1"),
                    input(&two),
                    input(node),
                    input(&remote),
                    input(&ten),
                    input(&zero),
                    input(b"\x03setting"),
                ],
                |out| assert!(out.is_empty()),
            )
        };
        delete();
        put();
        assert_eq!(
            sample("typed field delete with warm schema (48)", delete),
            (0, 0)
        );
        let field_conflict = || {
            call(
                handle,
                49,
                &[
                    input(b""),
                    input(table),
                    input(key),
                    input(field),
                    input(&two),
                    input(node),
                    input(&ten),
                    input(&zero),
                    input(&two),
                    input(node),
                ],
                |out| assert_eq!(out, &[2]),
            )
        };
        warm("stored field conflict (49)", (0, 0), &field_conflict);
        let session = || {
            call(
                handle,
                50,
                &[
                    input(b""),
                    input(b"\x03chat"),
                    input(node),
                    input(&zero),
                    input(&two),
                    input(&zero),
                ],
                |out| assert_eq!(out, &[1]),
            )
        };
        warm("stored session proof (50)", (0, 0), &session);
        let crew = || {
            call(
                handle,
                51,
                &[
                    input(b""),
                    input(b"\x03chat"),
                    input(b"\x04[\"chat\"]"),
                    input(node),
                    input(&remote),
                    input(b"\x03insert"),
                    input(&zero),
                ],
                |out| assert_eq!(out, &[1]),
            )
        };
        warm("stored Crew owner proof (51)", (0, 0), &crew);
        let event = || {
            call(
                handle,
                40,
                &[
                    input(b"put"),
                    input(b"\x04[\"chat\",1]"),
                    input(&two),
                    input(node),
                    input(&remote),
                    input(&ten),
                    input(b"\x03chat"),
                    input(&one),
                    input(b"\x03{\"seq\":1}"),
                ],
                |out| assert_eq!(out, &[1]),
            )
        };
        warm("typed event upsert (40)", (0, 0), &event);
        let persist = || {
            void(
                43,
                &[
                    input(b""),
                    input(&ten),
                    input(&remote),
                    input(&one),
                    input(&null),
                    input(&null),
                    input(table),
                    input(key),
                    input(field),
                    input(b"\x03new"),
                    input(&two),
                    input(node),
                    input(b"\x03"),
                    input(&zero),
                    input(b"\x03insert"),
                ],
            )
        };
        warm("typed batch persistence (43)", (0, 0), &persist);
        let replay = || {
            void(
                36,
                &[
                    input(b""),
                    input(&one),
                    input(table),
                    input(field),
                    input(&null),
                ],
            )
        };
        warm("replay visibility completion (36)", (0, 0), &replay);
        let reconcile = || {
            void(
                42,
                &[
                    input(b""),
                    input(&ten),
                    input(&remote),
                    input(&one),
                    input(&one),
                    input(b"\x03test"),
                ],
            )
        };
        warm("replay relay reconciliation (42)", (0, 0), &reconcile);
        let collect = || void(46, &[input(b""), input(&null), input(&remote), input(&one)]);
        warm("tombstone collection (46)", (0, 0), &collect);
        let archive_insert = || {
            call(
                handle,
                35,
                &[
                    input(replication::statement(19).unwrap().as_bytes()),
                    input(b"INSERT OR IGNORE INTO warm_archive VALUES (?,?,?)"),
                    input(b"\x03archive"),
                    input(b"\x03{}"),
                    input(b"\x03body"),
                ],
                |out| assert_eq!(out.len(), 16),
            )
        };
        sql(b"CREATE TEMP TABLE warm_archive(key TEXT PRIMARY KEY, extra TEXT, body TEXT)");
        warm("legacy archive insert (35)", (0, 0), &archive_insert);
        let legacy_event = || {
            call(
                handle,
                37,
                &[
                    input(b"SELECT ?1+?2+?3+?4+?5 > 0"),
                    input(b"UPDATE warm_archive SET extra=? WHERE key=?"),
                    input(b"SELECT ?1,?2,?3,?4,?5,?6"),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(b"\x03changed"),
                    input(b"\x03archive"),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(&one),
                    input(&one),
                ],
                |out| assert_eq!(out, &[1]),
            )
        };
        warm("legacy event apply (37)", (0, 0), &legacy_event);
        let journal = || {
            call(
                handle,
                47,
                &[
                    input(b""),
                    input(b"\x03archive"),
                    input(b"\x03{}"),
                    input(b"\x03body"),
                ],
                |out| assert_eq!(out.len(), 16),
            )
        };
        warm("archive journal duplicate check (47)", (0, 0), &journal);
        let commit = || {
            void(44, &complete);
            void(45, &[input(b"COMMIT")]);
        };
        commit();
        warm(
            "typed field put in a new page (45/48/44/45)",
            (0, 0),
            &|| {
                begin();
                put();
                commit();
            },
        );
        // Change SQLite's schema without invalidating the handle through a raw ABI call.
        run(
            (*handle.cast::<Handle>()).db,
            b"DROP TRIGGER sync_capture_mesh_settings_insert",
            &[],
            None,
        )
        .unwrap();
        begin();
        let mut output = [input(&[]), input(&[])];
        assert_eq!(
            ap_db_call_borrowed(
                handle,
                48,
                put_args.as_ptr(),
                put_args.len(),
                output.as_mut_ptr(),
                2
            ),
            ERR_FAILED
        );
        assert_eq!(
            &buf_bytes(&output[1]).unwrap()[4..],
            b"unknown replicated table or missing primary key"
        );
        rollback();
        warm("page begin and rollback (45)", (0, 0), &|| {
            begin();
            rollback();
        });
        let probe = || {
            let mut id = [0; 4];
            call(handle, 58, &[input(b"")], |out| {
                id.copy_from_slice(&out[..4])
            });
            call(
                handle,
                5,
                &[input(&id), input(&remote), input(&one)],
                |out| assert!(out.is_empty()),
            );
            call(handle, 6, &[input(&id)], |out| {
                assert_eq!(&out[6..], &0i64.to_le_bytes())
            });
            void(8, &[input(&id)]);
        };
        warm(
            "empty origin probe prepare/bind/step/finalize (58)",
            (0, 0),
            &probe,
        );
        ap_db_close(handle);
    }
}

#[test]
fn warm_advertised_operations_do_not_allocate() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
        warm_advertised_operations(ap_db_call, true);
        warm_advertised_operations(ap_db_call_borrowed, false);
    }
}

unsafe fn warm_advertised_operations(
    invoke: unsafe extern "C" fn(*mut c_void, u32, *const ApBuf, usize, *mut ApBuf, usize) -> i32,
    owned: bool,
) {
    let mut abi = ap_abi::info();
    assert_eq!(ap_db_abi(&mut abi), ERR_OK);
    let mut covered = 0;
    let mut operations = std::collections::BTreeSet::new();
    let mut warm = |bit: u32, op: u32, work: &mut dyn FnMut()| {
        work();
        let before = ap_db_alloc_count();
        assert_eq!(
            measure_rust(work),
            (0, 0),
            "capability {bit}, op {op} allocated (owned={owned})"
        );
        assert_eq!(
            ap_db_alloc_count(),
            before,
            "capability {bit}, op {op} allocated (owned={owned})"
        );
        covered |= 1 << bit;
        operations.insert(op);
    };
    let open = || {
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        handle
    };
    let command = |handle, op, args: &[ApBuf]| {
        let mut error = input(b"");
        let status = invoke(handle, op, args.as_ptr(), args.len(), &mut error, 1);
        assert_eq!(
            status,
            ERR_OK,
            "op {op}: {}",
            String::from_utf8_lossy(buf_bytes(&error).unwrap())
        );
        if owned {
            ap_db_free(error);
        }
    };
    let handles = [open(), open()];
    let mut handles = handles.into_iter();
    warm(0, 1, &mut || {
        let handle = handles.next().unwrap();
        command(handle, 1, &[input(b":memory:")]);
        ap_db_close(handle);
    });
    let h = open();
    command(h, 1, &[input(b":memory:")]);
    let run = |op, args: &[ApBuf]| command(h, op, args);
    let sql = |statement| run(2, &[input(statement)]);
    let with_result = |op, args: &[ApBuf], verify: &mut dyn FnMut(&[u8])| {
        let mut output = [input(b""), input(b"")];
        let status = invoke(h, op, args.as_ptr(), args.len(), output.as_mut_ptr(), 2);
        assert_eq!(
            status,
            ERR_OK,
            "op {op}: {}",
            String::from_utf8_lossy(buf_bytes(&output[1]).unwrap())
        );
        verify(buf_bytes(&output[0]).unwrap());
        if owned {
            for buffer in output {
                ap_db_free(buffer);
            }
        }
    };
    let result = |op, args: &[ApBuf]| with_result(op, args, &mut |_| {});
    let zero = [SQLITE_INTEGER, 0, 0, 0, 0, 0, 0, 0, 0];
    let one = [SQLITE_INTEGER, 1, 0, 0, 0, 0, 0, 0, 0];
    let origin = [SQLITE_BLOB, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let null = [SQLITE_NULL];
    let node = b"\x03node";
    let pk = b"\x04[\"fixture\"]";
    let args = |items: &[&[u8]]| items.iter().map(|bytes| input(bytes)).collect::<Vec<_>>();
    let prepare = |op, args: &[ApBuf]| {
        let mut id = [0; 4];
        with_result(op, args, &mut |out| id.copy_from_slice(&out[..4]));
        id
    };
    let step = |op, id: &[u8; 4]| result(op, &[input(id)]);
    warm(12, 39, &mut || run(39, &[input(b"")]));
    warm(0, 2, &mut || result(2, &[input(b"SELECT 1 AS fixture")]));
    warm(0, 3, &mut || {
        result(3, &[input(b"UPDATE sync_meta SET hlc=hlc WHERE id=1")])
    });
    warm(0, 4, &mut || {
        let id = prepare(4, &[input(b"SELECT ? AS fixture")]);
        step(8, &id);
    });
    let id = prepare(4, &[input(b"SELECT ? AS fixture")]);
    warm(0, 5, &mut || result(5, &[input(&id), input(&one)]));
    warm(0, 6, &mut || {
        result(5, &[input(&id), input(&one)]);
        step(6, &id);
        step(7, &id);
    });
    warm(0, 7, &mut || step(7, &id));
    warm(0, 8, &mut || {
        let id = prepare(4, &[input(b"SELECT ? AS fixture")]);
        step(8, &id);
    });
    step(8, &id);
    warm(0, 9, &mut || result(9, &[input(b"")]));
    for (bit, operations) in [
        (1, 10..=18),
        (2, 19..=31),
        (14, 41..=41),
        (24, 52..=52),
        (25, 53..=55),
        (26, 56..=56),
        (28, 58..=58),
    ] {
        sql(b"BEGIN IMMEDIATE");
        for op in operations {
            warm(bit, op, &mut || {
                let id = prepare(op, &[input(b"")]);
                step(8, &id);
            });
        }
        sql(b"ROLLBACK");
    }
    sql(b"CREATE TABLE fixture(id TEXT PRIMARY KEY, body TEXT); CREATE TRIGGER sync_capture_fixture_insert AFTER INSERT ON fixture BEGIN SELECT 1; END; INSERT INTO sync_batches(id,origin,seq) VALUES (1,zeroblob(16),1)");
    warm(17, 45, &mut || {
        run(45, &[input(b"BEGIN")]);
        run(45, &[input(b"ROLLBACK")]);
    });
    run(45, &[input(b"BEGIN")]);
    warm(27, 57, &mut || {
        run(57, &[input(b"BEGIN")]);
        run(57, &[input(b"RELEASE"), input(&one)]);
    });
    let migration = args(&[
        &[0; 4],
        b"migrations/0001_fixture.sql",
        b"CREATE TEMP TABLE IF NOT EXISTS fixture_migration(id)",
    ]);
    warm(3, 32, &mut || run(32, &migration));
    let capture = args(&[b"", b"fixture trigger", b"CREATE TEMP TRIGGER IF NOT EXISTS fixture_trigger AFTER INSERT ON fixture BEGIN SELECT 1; END"]);
    warm(4, 33, &mut || run(33, &capture));
    let policy = args(&[b"", b"fixture policy", b"SELECT 1"]);
    warm(7, 34, &mut || run(34, &policy));
    let journal = args(&[
        b"UPDATE sync_meta SET applying=? WHERE id=1",
        b"INSERT OR IGNORE INTO archive_edits(id,edit,body) VALUES (?,?,?)",
        b"\x03fixture",
        b"\x03{}",
        b"\x03body",
    ]);
    warm(8, 35, &mut || result(35, &journal));
    let replay = args(&[b"", &one]);
    warm(9, 36, &mut || run(36, &replay));
    let event = args(&[b"SELECT ?1 IS NOT NULL AND ?2 AND ?3 IS NOT NULL AND ?4 AND NOT ?5", b"DELETE FROM conversation_events WHERE session_id=? AND seq=?", b"INSERT OR REPLACE INTO event_clock(pk,hlc,node,origin,version,deleted) VALUES(?,?,?,?,?,?)", pk, &one, node, &one, &zero, b"\x03fixture", &one, pk, &one, node, &origin, &one, &one]);
    warm(10, 37, &mut || result(37, &event));
    let write = args(&[
        b"INSERT INTO fixture(id,body) VALUES (?,?) ON CONFLICT DO UPDATE SET body=excluded.body",
        b"\x03fixture",
        pk,
        b"\x03body",
        &one,
        node,
        &origin,
        &one,
        &zero,
        &zero,
        b"\x03fixture",
        b"\x03body",
    ]);
    warm(11, 38, &mut || result(38, &write));
    let typed_event = args(&[
        b"delete",
        pk,
        &one,
        node,
        &origin,
        &one,
        b"\x03fixture",
        &one,
    ]);
    warm(13, 40, &mut || result(40, &typed_event));
    let reconcile = args(&[b"", &one, &origin, &one, &one, b"\x03fixture reason"]);
    warm(14, 42, &mut || run(42, &reconcile));
    let persist = args(&[b"", &one, &origin, &one, &null, &null]);
    warm(15, 43, &mut || run(43, &persist));
    let collect = args(&[b"", &null, &origin, &one]);
    warm(18, 46, &mut || run(46, &collect));
    let typed_journal = args(&[b"", b"\x03typed fixture", b"\x03{}", b"\x03body"]);
    warm(19, 47, &mut || result(47, &typed_journal));
    let field = args(&[
        b"put",
        b"\x03fixture",
        pk,
        b"\x03body",
        &one,
        node,
        &origin,
        &one,
        &zero,
        b"\x03fixture",
        b"\x03body",
    ]);
    warm(20, 48, &mut || result(48, &field));
    let conflict = args(&[
        b"",
        b"\x03fixture",
        pk,
        b"\x03body",
        &one,
        node,
        &one,
        &zero,
        &one,
        node,
    ]);
    warm(21, 49, &mut || result(49, &conflict));
    let owner = args(&[b"", b"\x03fixture", node, &zero, &one, &one]);
    warm(22, 50, &mut || result(50, &owner));
    let thread = args(&[b"", b"\x03fixture", pk, node, &origin, b"\x03insert", &one]);
    warm(23, 51, &mut || result(51, &thread));
    let finish = args(&[b"", &one, &origin, &one]);
    warm(16, 44, &mut || run(44, &finish));
    run(45, &[input(b"ROLLBACK")]);
    // A zero-initialized wire fixture describes empty clocks and node buffers.
    let facts: conflict::FieldConflict = std::mem::zeroed();
    warm(5, 0, &mut || {
        assert_eq!(conflict::ap_db_field_conflict(&facts), 2)
    });
    warm(6, 0, &mut || {
        assert_eq!(conflict::ap_db_session_owner(1, 1, 1, 2), 1)
    });
    if !owned {
        warm(29, 2, &mut || {
            with_result(2, &[input(b"SELECT 1 AS fixture")], &mut |out| {
                assert_eq!(
                    out,
                    b"\x01\0\0\0\x07\0\0\0fixture\x01\x08\0\0\0\x01\0\0\0\0\0\0\0"
                );
            });
        });
    }
    let expected = if owned {
        abi.caps & !(1 << 29)
    } else {
        abi.caps
    };
    assert_eq!(expected, covered, "missing fixtures for capability bits");
    for op in 1..=u8::MAX as u32 {
        let known =
            ap_db_call(null_mut(), op, std::ptr::null(), 0, null_mut(), 0) != ERR_UNSUPPORTED;
        assert_eq!(
            known,
            operations.contains(&op),
            "missing or obsolete fixture for op {op}"
        );
    }
    ap_db_close(h);
}
