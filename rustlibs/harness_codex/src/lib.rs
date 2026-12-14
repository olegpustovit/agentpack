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
    let output: Vec<u8> = match (op, input) {
        (1, argv) => {
            if argv.iter().any(|arg| {
                matches!(
                    unsafe { input_bytes(arg) },
                    b"--dangerously-bypass-approvals-and-sandbox" | b"--yolo"
                )
            }) {
                b"none".to_vec()
            } else if argv
                .first()
                .is_none_or(|arg| unsafe { input_bytes(arg) }.starts_with(b"-"))
            {
                b"before".to_vec()
            } else {
                b"after".to_vec()
            }
        }
        (2, []) => b"login\0--device-auth".to_vec(),
        (3, [name, capacity]) => {
            let name = unsafe { input_bytes(name) };
            if (unsafe { input_bytes(capacity) }) == b"capacity" {
                b"Model at capacity".to_vec()
            } else {
                match name {
                    b"serverOverloaded" => b"Model at capacity".to_vec(),
                    b"rateLimitExceeded" => b"Rate limited".to_vec(),
                    b"internalServerError" => b"Model service error".to_vec(),
                    b"httpConnectionFailed"
                    | b"responseStreamConnectionFailed"
                    | b"responseStreamDisconnected" => b"Connection lost".to_vec(),
                    _ => b"Model request failed".to_vec(),
                }
            }
        }
        _ => return ERR_UNSUPPORTED,
    };
    let bytes = Box::leak(output.into_boxed_slice());
    unsafe {
        out.write(ApBuf {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len(),
        })
    };
    ERR_OK
}

/// # Safety
/// The buffer must have been returned by this library and not already freed.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_codex_free(buf: ApBuf) {
    if !buf.ptr.is_null() {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                buf.ptr, buf.len,
            )))
        };
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_codex_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_codex_alloc_count() -> u64 {
    ap_mem::alloc_count()
}
