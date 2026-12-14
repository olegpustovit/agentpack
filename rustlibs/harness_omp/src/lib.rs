use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_omp_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    unsafe { out.write(ap_abi::info()) };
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
    let output: Vec<u8> = match (op, input) {
        (1, []) => b"--plugin-dir\0--config\0--yolo".to_vec(),
        (2, [provider]) => match unsafe { input_bytes(provider) } {
            b"anthropic" | b"openai-codex" | b"google-gemini-cli" | b"openrouter" => {
                b"login\0url".to_vec()
            }
            _ => b"invalid".to_vec(),
        },
        (3, []) => b"acp\0--tools=todo,web_search\0--tools=todo,web_search,task".to_vec(),
        (4, [line]) => match rewrite(unsafe { input_bytes(line) }) {
            Some(line) => line,
            None => b"unchanged".to_vec(),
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
pub unsafe extern "C" fn libap_harness_omp_free(buf: ApBuf) {
    if !buf.ptr.is_null() {
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                buf.ptr, buf.len,
            )))
        };
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_omp_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_omp_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

fn rewrite(line: &[u8]) -> Option<Vec<u8>> {
    use serde_json::{json, Value};
    let envelope: Value = serde_json::from_slice(line).ok()?;
    let mut params = envelope.get("params")?.as_object()?.clone();
    match envelope.get("method")?.as_str()? {
        "_session/steering" => {
            let mut prompt = params.remove("prompt").unwrap_or(Value::Null);
            if prompt.is_null() {
                let text = params.get("text")?.as_str()?.to_owned();
                if text.is_empty() {
                    return None;
                }
                prompt = json!([{"type":"text", "text":text}]);
            }
            params
                .retain(|key, _| matches!(key.as_str(), "sessionId" | "_meta" | "mode" | "model"));
            params.entry("sessionId").or_insert(Value::Null);
            params.insert("prompt".into(), prompt);
        }
        "session/prompt" => {
            let steering = params.get("_meta")?.get("steering")?.as_object()?;
            let text = steering
                .get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| steering.get("message").and_then(Value::as_str))
                .filter(|s| !s.is_empty())?;
            let mut prompt = vec![json!({"type":"text", "text":text})];
            if let Some(items) = params.get("prompt").and_then(Value::as_array) {
                prompt.extend(items.iter().cloned());
            }
            params.insert("prompt".into(), Value::Array(prompt));
        }
        _ => return None,
    }
    if let Some(meta) = params.get_mut("_meta").and_then(Value::as_object_mut) {
        meta.remove("steering");
        if meta.is_empty() {
            params.remove("_meta");
        }
    }
    let mut output =
        json!({"jsonrpc": envelope["jsonrpc"], "method": "session/prompt", "params": params});
    if let Some(id) = envelope.get("id") {
        output["id"] = id.clone();
    }
    serde_json::to_vec(&output).ok()
}
