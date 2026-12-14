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
    unsafe { out.write(ap_abi::info()) };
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
    let output: Vec<u8> = match (op, input) {
        (1, []) => b"--workspace\0--force\0--yolo\0--trust".to_vec(),
        (2, []) => b"login\0NO_OPEN_BROWSER=1".to_vec(),
        (3, []) => b"acp".to_vec(),
        (4, [kind]) => match unsafe { input_bytes(kind) } {
            b"ask_question" | b"create_plan" => b"request".to_vec(),
            b"update_todos" | b"task" | b"generate_image" => b"notice".to_vec(),
            _ => b"drop".to_vec(),
        },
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
pub unsafe extern "C" fn libap_harness_cursor_free(buf: ApBuf) {
    if !buf.ptr.is_null() {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                buf.ptr, buf.len,
            )))
        };
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_cursor_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_cursor_alloc_count() -> u64 {
    ap_mem::alloc_count()
}
