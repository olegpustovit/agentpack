use super::tests::input;
use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;

pub(super) static SQLITE_TEST: Mutex<()> = Mutex::new(());

struct Count;

#[global_allocator]
static ALLOC: Count = Count;

thread_local! {
    static COUNTS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            let _ = COUNTS.try_with(|counts| {
                let (calls, bytes) = counts.get();
                counts.set((calls + 1, bytes + layout.size() as u64));
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

pub(super) fn measure_rust(work: impl FnOnce()) -> (u64, u64) {
    let (before_calls, before_bytes) = COUNTS.get();
    work();
    let (after_calls, after_bytes) = COUNTS.get();
    (after_calls - before_calls, after_bytes - before_bytes)
}

extern "C" {
    fn sqlite3_status64(op: c_int, current: *mut i64, high: *mut i64, reset: c_int) -> c_int;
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
    let status = ap_db_call(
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
    for result in output {
        ap_db_free(result);
    }
}

fn sample(label: &str, work: impl FnOnce()) -> (u64, u64) {
    let (before, _) = sqlite_memory(true);
    let (calls, bytes) = measure_rust(work);
    let (after, peak) = sqlite_memory(false);
    println!(
        "{label}: Rust {calls} allocs / {bytes} B, SQLite peak +{} B, net {:+} B",
        peak - before,
        after - before
    );
    (calls, bytes)
}

#[test]
fn warm_statement_and_replication_allocations() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        let empty = [input(&[])];
        call(handle, 1, &[input(b":memory:")], |_| {});
        let sql = |sql: &[u8]| {
            assert_eq!(ap_db_call(handle, 2, &input(sql), 1, null_mut(), 0), ERR_OK);
        };
        sql(include_bytes!(
            "../../../internal/state/migrations/0059_origin_log.sql"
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
            (4, 73)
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
            (3, 38)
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
            (13, 1010)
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
        assert_eq!(sample("typed apply HLC merge (25)", apply), (2, 28));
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
            (1, 16)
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
        assert_eq!(sample("generic exec with result", exec), (1, 16));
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
