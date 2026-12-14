use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 1;
    unsafe { out.write(info) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_open(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    unsafe { out.write(std::ptr::dangling_mut()) };
    ERR_OK
}

unsafe fn input_bytes(buf: &ApBuf) -> &[u8] {
    if buf.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }
    }
}

/// # Safety
/// Input descriptors and nonempty buffers must be readable, and out writable.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_call(
    handle: *mut c_void,
    op: u32,
    inn: *const ApBuf,
    nin: usize,
    out: *mut ApBuf,
    nout: usize,
) -> i32 {
    if handle.is_null() || out.is_null() || nout != 1 || (nin != 0 && inn.is_null()) {
        return ERR_FAILED;
    }
    let input = if nin == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(inn, nin) }
    };
    let output: &[u8] = match (op, input) {
        (1, []) => b"--workspace\0--force\0--yolo\0--trust",
        (2, []) => b"login\0NO_OPEN_BROWSER=1",
        (3, []) => b"acp",
        (4, [kind]) => classify(unsafe { input_bytes(kind) }),
        (5, [method, request]) => match (unsafe { input_bytes(method) }, unsafe {
            input_bytes(request)
        }) {
            (b"cursor/ask_question", b"true") => b"ask_question\0_agentpack/cursor/ask_question",
            (b"cursor/create_plan", b"true") => b"create_plan\0_agentpack/cursor/create_plan",
            (method, b"true" | b"false") => match method.strip_prefix(b"cursor/") {
                Some(b"ask_question") => b"ask_question",
                Some(b"create_plan") => b"create_plan",
                Some(b"update_todos") => b"update_todos",
                Some(b"task") => b"task",
                Some(b"generate_image") => b"generate_image",
                Some(_) => b"drop",
                None => return ERR_UNSUPPORTED,
            },
            _ => return ERR_UNSUPPORTED,
        },
        _ => return ERR_UNSUPPORTED,
    };
    unsafe {
        out.write(ApBuf {
            ptr: output.as_ptr().cast_mut(),
            len: output.len(),
        })
    };
    ERR_OK
}

// Returned bytes are static; the caller must not modify them.
#[no_mangle]
pub extern "C" fn libap_harness_cursor_free(_buf: ApBuf) {}

#[no_mangle]
pub extern "C" fn libap_harness_cursor_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_cursor_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

fn classify(kind: &[u8]) -> &'static [u8] {
    match kind {
        b"ask_question" | b"create_plan" => b"request",
        b"update_todos" | b"task" | b"generate_image" => b"notice",
        _ => b"drop",
    }
}

#[cfg(test)]
#[test]
fn warm_calls_do_not_allocate() {
    fn input(bytes: &'static [u8]) -> ApBuf {
        ApBuf {
            ptr: bytes.as_ptr().cast_mut(),
            len: bytes.len(),
        }
    }
    let handle = std::ptr::dangling_mut();
    let mut out = input(b"");
    for (op, args) in [
        (1, &[][..]),
        (2, &[]),
        (3, &[]),
        (4, &[input(b"ask_question")]),
    ] {
        let mut call = || unsafe {
            libap_harness_cursor_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
        };
        assert_eq!(call(), ERR_OK);
        let before = ap_mem::alloc_bytes();
        let status = std::hint::black_box(call());
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, 0);
    }
}
