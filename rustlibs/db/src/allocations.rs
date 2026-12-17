use super::tests::input;
use super::*;
use std::sync::Mutex;

pub(super) static SQLITE_TEST: Mutex<()> = Mutex::new(());

pub(super) fn measure_rust(work: impl FnOnce()) -> (u64, u64) {
    let (before_calls, before_bytes) = ap_mem::thread_counts();
    work();
    let (after_calls, after_bytes) = ap_mem::thread_counts();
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

#[test]
fn warm_advertised_operations_do_not_allocate() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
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
                "capability {bit}, op {op} allocated"
            );
            assert_eq!(
                ap_db_alloc_count(),
                before,
                "capability {bit}, op {op} allocated"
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
            let status = ap_db_call(handle, op, args.as_ptr(), args.len(), &mut error, 1);
            assert_eq!(
                status,
                ERR_OK,
                "op {op}: {}",
                String::from_utf8_lossy(buf_bytes(&error).unwrap())
            );
            ap_db_free(error);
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
        let result = |op, args: &[ApBuf]| call(h, op, args, |_| {});
        let zero = [SQLITE_INTEGER, 0, 0, 0, 0, 0, 0, 0, 0];
        let one = [SQLITE_INTEGER, 1, 0, 0, 0, 0, 0, 0, 0];
        let origin = [SQLITE_BLOB, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let null = [SQLITE_NULL];
        let node = b"\x03node";
        let pk = b"\x04[\"fixture\"]";
        let args = |items: &[&[u8]]| items.iter().map(|bytes| input(bytes)).collect::<Vec<_>>();
        let prepare = |op, args: &[ApBuf]| {
            let mut id = [0; 4];
            call(h, op, args, |out| id.copy_from_slice(&out[..4]));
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
        let write = args(&[b"INSERT INTO fixture(id,body) VALUES (?,?) ON CONFLICT DO UPDATE SET body=excluded.body", b"\x03fixture", pk, b"\x03body", &one, node, &origin, &one, &zero, &zero, b"\x03fixture", b"\x03body"]);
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
        assert_eq!(abi.caps, covered, "missing fixtures for capability bits");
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
}
