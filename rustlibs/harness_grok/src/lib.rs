use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    unsafe { out.write(ap_abi::info()) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_open(out: *mut *mut c_void) -> i32 {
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
pub unsafe extern "C" fn libap_harness_grok_call(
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
        (1, []) => b"--cwd\0--always-approve".to_vec(),
        (2, []) => b"login\0--device-auth".to_vec(),
        (3, []) => b"agent\0stdio\0grok.com".to_vec(),
        (4, [line]) => adapt(unsafe { input_bytes(line) }).unwrap_or_else(|| b"unchanged".to_vec()),
        (5, [line]) => {
            profile(unsafe { input_bytes(line) }).unwrap_or_else(|| b"unchanged".to_vec())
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
pub unsafe extern "C" fn libap_harness_grok_free(buf: ApBuf) {
    if !buf.ptr.is_null() {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                buf.ptr, buf.len,
            )))
        };
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_grok_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_grok_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

fn adapt(line: &[u8]) -> Option<Vec<u8>> {
    use serde_json::{json, Value};
    let envelope: Value = serde_json::from_slice(line).ok()?;
    let method = envelope.get("method")?.as_str()?;
    let method = method
        .strip_prefix("_x.ai/")
        .or_else(|| method.strip_prefix("x.ai/"))?;
    if method == "authenticate" {
        return None;
    }
    if !(matches!(method, "session/update" | "session_notification")
        || method.ends_with("/session/update"))
        || !envelope["params"].is_object()
    {
        return Some(b"drop".to_vec());
    }
    let mut output = json!({"jsonrpc": envelope["jsonrpc"], "method": "session/update", "params": envelope["params"]});
    if let Some(id) = envelope.get("id") {
        output["id"] = id.clone();
    }
    serde_json::to_vec(&output).ok()
}

fn profile(line: &[u8]) -> Option<Vec<u8>> {
    use serde_json::{json, Value};
    let mut envelope: Value = serde_json::from_slice(line).ok()?;
    if !matches!(
        envelope.get("method")?.as_str()?,
        "session/new" | "session/load" | "session/resume"
    ) {
        return None;
    }
    let params = envelope.get_mut("params")?.as_object_mut()?;
    let meta = params.entry("_meta").or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta["agentProfile"] = json!({
        "name": "grok-build-plan",
        "description": "Grok Build agent with plan mode support.",
        "disallowedTools": ["bash", "run_terminal_command", "run_terminal_cmd", "read_file", "search_replace", "write", "edit", "apply_patch", "list_dir", "grep", "monitor", "hashline_read", "hashline_edit", "hashline_grep"],
    });
    serde_json::to_vec(&envelope).ok()
}
