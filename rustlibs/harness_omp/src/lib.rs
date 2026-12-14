use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_STEERING_META_SOURCE: u32 = 5;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_omp_abi(out: *mut AbiInfo) -> i32 {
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
pub unsafe extern "C" fn libap_harness_omp_open(out: *mut *mut c_void) -> i32 {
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
pub unsafe extern "C" fn libap_harness_omp_call(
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
        (1, []) => b"--plugin-dir\0--config\0--yolo",
        (2, [provider]) => match unsafe { input_bytes(provider) } {
            b"anthropic" | b"openai-codex" | b"google-gemini-cli" | b"openrouter" => b"login\0url",
            _ => b"invalid",
        },
        (3, []) => b"acp\0--tools=todo,web_search\0--tools=todo,web_search,task",
        (4, [method]) => match unsafe { input_bytes(method) } {
            b"_session/steering" => b"steer",
            b"session/prompt" => b"prompt",
            _ => b"unchanged",
        },
        (OP_STEERING_META_SOURCE, [text, message]) => {
            match (unsafe { input_bytes(text) }, unsafe {
                input_bytes(message)
            }) {
                (b"true", b"true" | b"false") => b"text",
                (b"false", b"true") => b"message",
                (b"false", b"false") => b"none",
                _ => return ERR_FAILED,
            }
        }
        (6, [method, prompt, steering_text, meta_text, meta_message]) => {
            let fields = [prompt, steering_text, meta_text, meta_message]
                .map(|field| unsafe { input_bytes(field) });
            if fields
                .iter()
                .any(|field| !matches!(*field, b"true" | b"false"))
            {
                return ERR_UNSUPPORTED;
            }
            match (unsafe { input_bytes(method) }, fields) {
                (b"_session/steering", [b"true", ..]) => b"steering-prompt",
                (b"_session/steering", [_, b"true", ..]) => b"steering-text",
                (b"session/prompt", [_, _, b"true", _]) => b"prompt-text",
                (b"session/prompt", [_, _, _, b"true"]) => b"prompt-message",
                _ => b"unchanged",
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
pub extern "C" fn libap_harness_omp_free(_buf: ApBuf) {}

#[no_mangle]
pub extern "C" fn libap_harness_omp_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_omp_alloc_count() -> u64 {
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
        (1, &[][..]),
        (2, &[input(b"anthropic")]),
        (3, &[]),
        (4, &[input(b"session/prompt")]),
        (OP_STEERING_META_SOURCE, &[input(b"true"), input(b"true")]),
        (OP_STEERING_META_SOURCE, &[input(b"true"), input(b"false")]),
        (OP_STEERING_META_SOURCE, &[input(b"false"), input(b"true")]),
        (OP_STEERING_META_SOURCE, &[input(b"false"), input(b"false")]),
    ] {
        let mut call = || unsafe {
            libap_harness_omp_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
        };
        assert_eq!(call(), ERR_OK);
        let before = ap_mem::alloc_bytes();
        let status = std::hint::black_box(call());
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, 0);
    }
}
