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
fn warm_statement_allocations() {
    let _sqlite = SQLITE_TEST.lock().unwrap();
    unsafe {
        install_sqlite_counter();
        let mut handle = null_mut();
        assert_eq!(ap_db_open(&mut handle), ERR_OK);
        call(handle, 1, &[input(b":memory:")], |_| {});
        let sql = |sql: &[u8]| {
            assert_eq!(ap_db_call(handle, 2, &input(sql), 1, null_mut(), 0), ERR_OK);
        };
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
