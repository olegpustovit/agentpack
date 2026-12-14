use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};
use serde_json::{json, Map, Value};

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
    if let (6 | 7, [line]) = (op, input) {
        return unsafe { write_frame(op, input_bytes(line), out) };
    }
    if matches!(op, 8 | 9) {
        return unsafe { command_plan(op, input, out) };
    }
    let output: &[u8] = match (op, input) {
        (1, []) => b"--cwd\0--always-approve",
        (2, []) => b"login\0--device-auth",
        (3, []) => b"agent\0stdio\0grok.com",
        (4, [method]) => classify(unsafe { input_bytes(method) }),
        (5, [method]) => match unsafe { input_bytes(method) } {
            b"session/new" | b"session/load" | b"session/resume" => b"profile",
            _ => b"unchanged",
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

const FRAME_LIMIT: usize = 1 << 20;

enum Frame {
    Unchanged,
    Drop,
    Rewrite(Value),
}

unsafe fn write_frame(op: u32, line: &[u8], out: *mut ApBuf) -> i32 {
    if line.len() > FRAME_LIMIT {
        return ERR_UNSUPPORTED;
    }
    let Ok(Value::Object(envelope)) = serde_json::from_slice(line) else {
        return ERR_UNSUPPORTED;
    };
    let frame = if op == 6 {
        adapt_agent(envelope)
    } else {
        rewrite_profile(envelope)
    };
    let buf = match frame {
        Frame::Unchanged => static_buf(b"unchanged"),
        Frame::Drop => static_buf(b"drop"),
        Frame::Rewrite(frame) => return unsafe { write_json(frame, out) },
    };
    unsafe { out.write(buf) };
    ERR_OK
}

unsafe fn command_plan(op: u32, input: &[ApBuf], out: *mut ApBuf) -> i32 {
    if input
        .iter()
        .try_fold(input.len(), |total, arg| total.checked_add(arg.len))
        .unwrap_or(usize::MAX)
        > FRAME_LIMIT
    {
        return ERR_UNSUPPORTED;
    }
    let mut args = Vec::with_capacity(input.len());
    for arg in input {
        let Ok(arg) = std::str::from_utf8(unsafe { input_bytes(arg) }) else {
            return ERR_UNSUPPORTED;
        };
        if arg.contains('\0') {
            return ERR_UNSUPPORTED;
        }
        args.push(arg);
    }
    let plan = match (op, args.as_slice()) {
        (8, [home, workspace, yolo @ ("true" | "false"), argv @ ..]) => {
            let mut planned = Vec::with_capacity(argv.len() + 3);
            if *yolo == "true" && !argv.contains(&"--always-approve") {
                planned.push("--always-approve");
            }
            let has_workspace = argv.iter().enumerate().any(|(index, arg)| {
                arg.starts_with("--cwd=") || (*arg == "--cwd" && index + 1 < argv.len())
            });
            if !has_workspace {
                planned.extend(["--cwd", workspace]);
            }
            planned.extend(argv);
            json!({"argv": planned, "env": [format!("GROK_HOME={home}")]})
        }
        (9, [home]) => json!({
            "argv": ["login", "--device-auth"],
            "env": [format!("GROK_HOME={home}"), "GROK_LOGIN_DEVICE_FLOW=true"]
        }),
        _ => return ERR_UNSUPPORTED,
    };
    unsafe { write_json(plan, out) }
}

unsafe fn write_json(value: Value, out: *mut ApBuf) -> i32 {
    let Ok(bytes) = serde_json::to_vec(&value) else {
        return ERR_FAILED;
    };
    if bytes.len() > FRAME_LIMIT {
        return ERR_UNSUPPORTED;
    }
    let mut bytes = bytes.into_boxed_slice();
    let buf = ApBuf {
        ptr: bytes.as_mut_ptr(),
        len: bytes.len(),
    };
    let _ = Box::into_raw(bytes);
    unsafe { out.write(buf) };
    ERR_OK
}

fn static_buf(bytes: &'static [u8]) -> ApBuf {
    ApBuf {
        ptr: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
    }
}

fn adapt_agent(mut envelope: Map<String, Value>) -> Frame {
    let method = envelope
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match classify(method.as_bytes()) {
        b"drop" => Frame::Drop,
        b"update" => {
            let Some(params @ Value::Object(_)) = envelope.remove("params") else {
                return Frame::Drop;
            };
            let mut out = Map::new();
            out.insert(
                "jsonrpc".to_owned(),
                envelope.remove("jsonrpc").unwrap_or(Value::Null),
            );
            out.insert(
                "method".to_owned(),
                Value::String("session/update".to_owned()),
            );
            out.insert("params".to_owned(), params);
            if let Some(id) = envelope.remove("id") {
                out.insert("id".to_owned(), id);
            }
            Frame::Rewrite(Value::Object(out))
        }
        _ => Frame::Unchanged,
    }
}

fn rewrite_profile(mut envelope: Map<String, Value>) -> Frame {
    if !matches!(
        envelope.get("method").and_then(Value::as_str),
        Some("session/new" | "session/load" | "session/resume")
    ) {
        return Frame::Unchanged;
    }
    let Some(params) = envelope.get_mut("params").and_then(Value::as_object_mut) else {
        return Frame::Unchanged;
    };
    let meta = params
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    if !meta.is_object() {
        *meta = Value::Object(Map::new());
    }
    if let Value::Object(meta) = meta {
        meta.insert("agentProfile".to_owned(), json!({
            "name": "grok-build-plan",
            "description": "Grok Build agent with plan mode support.",
            "disallowedTools": [
                "bash", "run_terminal_command", "run_terminal_cmd", "read_file", "search_replace",
                "write", "edit", "apply_patch", "list_dir", "grep", "monitor", "hashline_read",
                "hashline_edit", "hashline_grep"
            ]
        }));
    }
    Frame::Rewrite(Value::Object(envelope))
}

/// # Safety
/// buf must be an unmodified output from this library. Only JSON objects are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_free(buf: ApBuf) {
    if !buf.ptr.is_null() && buf.len != 0 && unsafe { *buf.ptr } == b'{' {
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

fn classify(method: &[u8]) -> &'static [u8] {
    let Some(method) = method
        .strip_prefix(b"_x.ai/")
        .or_else(|| method.strip_prefix(b"x.ai/"))
    else {
        return b"unchanged";
    };
    if method == b"authenticate" {
        return b"unchanged";
    }
    if matches!(method, b"session/update" | b"session_notification")
        || method.ends_with(b"/session/update")
    {
        return b"update";
    }
    b"drop"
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
        (4, &[input(b"x.ai/session/update")]),
        (5, &[input(b"session/new")]),
    ] {
        let mut call = || unsafe {
            libap_harness_grok_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
        };
        assert_eq!(call(), ERR_OK);
        let before = ap_mem::alloc_bytes();
        let status = std::hint::black_box(call());
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, 0);
    }
}
