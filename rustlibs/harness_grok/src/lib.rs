use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_ACP_COMMAND: u32 = 14;
const OP_REFUSE_TOOL: u32 = 15;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 2;
    info.caps = (1 << (OP_ACP_COMMAND - 1)) | (1 << (OP_REFUSE_TOOL - 1));
    unsafe { out.write(info) };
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
    if matches!(op, 12..=OP_ACP_COMMAND) {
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
        (10, [method]) => match unsafe { input_bytes(method) } {
            b"session/new" | b"session/load" | b"session/resume" => PROFILE,
            _ => b"unchanged",
        },
        (11, [method, object]) => match (classify(unsafe { input_bytes(method) }), unsafe {
            input_bytes(object)
        }) {
            (b"update", b"true") => b"session/update",
            (b"update", b"false") | (b"drop", b"true" | b"false") => b"drop",
            (b"unchanged", b"true" | b"false") => b"unchanged",
            _ => return ERR_UNSUPPORTED,
        },
        (OP_REFUSE_TOOL, [tool]) => {
            let tool = unsafe { input_bytes(tool) };
            if !tool.starts_with(b"agentpack__") && tool.windows(2).any(|pair| pair == b"__") {
                b"refuse"
            } else {
                b"allow"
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

const FRAME_LIMIT: usize = 1 << 20;

const PROFILE: &[u8] = br#"{"description":"Grok Build agent with plan mode support.","disallowedTools":["bash","run_terminal_command","run_terminal_cmd","read_file","search_replace","write","edit","apply_patch","list_dir","grep","monitor","hashline_read","hashline_edit","hashline_grep"],"name":"grok-build-plan"}"#;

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
    let mut fields = vec!["plan"];
    let home_env;
    match (op, args.as_slice()) {
        (12, [home, workspace, yolo @ ("true" | "false"), argv @ ..]) => {
            home_env = format!("GROK_HOME={home}");
            fields.push(&home_env);
            append_launch_args(&mut fields, workspace, *yolo == "true", argv);
        }
        (13, [home]) => {
            home_env = format!("GROK_HOME={home}");
            fields.extend([
                home_env.as_str(),
                "GROK_LOGIN_DEVICE_FLOW=true",
                "login",
                "--device-auth",
            ]);
        }
        (
            OP_ACP_COMMAND,
            [home, workspace, yolo @ ("true" | "false"), code @ ("true" | "false")],
        ) => {
            home_env = format!("GROK_HOME={home}");
            let policy = if *code == "true" {
                "code-mode"
            } else {
                "plain"
            };
            fields.extend(["grok.com", policy, home_env.as_str()]);
            append_launch_args(&mut fields, workspace, *yolo == "true", &["agent", "stdio"]);
        }
        _ => return ERR_UNSUPPORTED,
    }
    let bytes = fields.join("\0");
    if bytes.len() > FRAME_LIMIT {
        return ERR_UNSUPPORTED;
    }
    let mut bytes = bytes.into_bytes().into_boxed_slice();
    let buf = ApBuf {
        ptr: bytes.as_mut_ptr(),
        len: bytes.len(),
    };
    let _ = Box::into_raw(bytes);
    unsafe { out.write(buf) };
    ERR_OK
}

fn append_launch_args<'a>(
    fields: &mut Vec<&'a str>,
    workspace: &'a str,
    yolo: bool,
    argv: &[&'a str],
) {
    if yolo && !argv.contains(&"--always-approve") {
        fields.push("--always-approve");
    }
    let has_workspace = argv.iter().enumerate().any(|(index, arg)| {
        arg.starts_with("--cwd=") || (*arg == "--cwd" && index + 1 < argv.len())
    });
    if !has_workspace {
        fields.extend(["--cwd", workspace]);
    }
    fields.extend(argv);
}

/// # Safety
/// buf must be an unmodified output from this library. Only tagged plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_free(buf: ApBuf) {
    if !buf.ptr.is_null()
        && buf.len >= 5
        && unsafe { std::slice::from_raw_parts(buf.ptr, 5) } == b"plan\0"
    {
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
        (10, &[input(b"session/load")]),
        (11, &[input(b"x.ai/session/update"), input(b"true")]),
        (OP_REFUSE_TOOL, &[input(b"other__tool")]),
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
