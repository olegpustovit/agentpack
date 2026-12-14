use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_codex_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    unsafe { out.write(ap_abi::info()) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_codex_open(out: *mut *mut c_void) -> i32 {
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
pub unsafe extern "C" fn libap_harness_codex_call(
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
        (1, argv) => {
            if argv.iter().any(|arg| {
                matches!(
                    unsafe { input_bytes(arg) },
                    b"--dangerously-bypass-approvals-and-sandbox" | b"--yolo"
                )
            }) {
                b"none"
            } else if argv
                .first()
                .is_none_or(|arg| unsafe { input_bytes(arg) }.starts_with(b"-"))
            {
                b"before"
            } else {
                b"after"
            }
        }
        (2, []) => b"login\0--device-auth",
        (3, [name, capacity]) => {
            let name = unsafe { input_bytes(name) };
            if (unsafe { input_bytes(capacity) }) == b"capacity" {
                b"Model at capacity"
            } else {
                match name {
                    b"serverOverloaded" => b"Model at capacity",
                    b"rateLimitExceeded" => b"Rate limited",
                    b"internalServerError" => b"Model service error",
                    b"httpConnectionFailed"
                    | b"responseStreamConnectionFailed"
                    | b"responseStreamDisconnected" => b"Connection lost",
                    _ => b"Model request failed",
                }
            }
        }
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
pub extern "C" fn libap_harness_codex_free(_buf: ApBuf) {}

#[no_mangle]
pub extern "C" fn libap_harness_codex_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_codex_alloc_count() -> u64 {
    ap_mem::alloc_count()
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
        (1, &[input(b"exec")][..]),
        (2, &[]),
        (3, &[input(b"rateLimitExceeded"), input(b"")]),
    ] {
        let mut call = || unsafe {
            libap_harness_codex_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
        };
        assert_eq!(call(), ERR_OK);
        let before = ap_mem::alloc_bytes();
        let status = std::hint::black_box(call());
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, 0);
    }
}
