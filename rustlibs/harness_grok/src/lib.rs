use std::ffi::c_void;

use ap_abi::output::{publish, reclaim, Output};

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

mod staging;
mod limits;

const OP_LIMITS: u32 = 20;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_ACP_COMMAND: u32 = 14;
const OP_REFUSE_TOOL: u32 = 15;
const OP_STAGE_COMPANION: u32 = 16;
const OP_STAGE_MCP: u32 = 17;
const OP_STAGE_REMOTE_MCP: u32 = 18;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 5;
    info.caps = (1 << (OP_ACP_COMMAND - 1))
        | (1 << (OP_REFUSE_TOOL - 1))
        | (1 << (OP_STAGE_COMPANION - 1))
        | (1 << (OP_STAGE_MCP - 1))
        | (1 << (OP_STAGE_REMOTE_MCP - 1))
        | (1 << (OP_LIMITS - 1));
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
    if op == OP_LIMITS {
        let Some(window) = limits::project(input) else { return ERR_UNSUPPORTED; };
        unsafe { out.write(window) };
        return ERR_OK;
    }
    if matches!(op, 12..=OP_ACP_COMMAND) {
        return unsafe { command_plan(op, input, out) };
    }
    if matches!(op, OP_STAGE_MCP | OP_STAGE_REMOTE_MCP) {
        let mut config = PLAN.with(Output::take);
        if staging::mcp(input, op == OP_STAGE_REMOTE_MCP, &mut config).is_none() {
            PLAN.with(|slot| slot.recycle(config));
            return ERR_UNSUPPORTED;
        }
        unsafe { out.write(publish(config)) };
        return ERR_OK;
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
        (OP_STAGE_COMPANION, [kind]) => {
            let Some(contents) = staging::companion(unsafe { input_bytes(kind) }) else {
                return ERR_UNSUPPORTED;
            };
            contents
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
    fn bytes(arg: &ApBuf) -> &[u8] {
        unsafe { input_bytes(arg) }
    }
    if input.iter().any(|arg| {
        let bytes = bytes(arg);
        bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
    }) {
        return ERR_UNSUPPORTED;
    }
    let (home, workspace, yolo, argv, header) = match (op, input) {
        (12, [home, workspace, yolo, argv @ ..]) => {
            (home, Some(workspace), bytes(yolo), argv, b"plan".as_slice())
        }
        (13, [home]) => {
            (home, None, b"false".as_slice(), &[][..], b"plan".as_slice())
        }
        (OP_ACP_COMMAND, [home, workspace, yolo, code]) => {
            let header = match bytes(code) {
                b"true" => b"plan\0grok.com\0code-mode".as_slice(),
                b"false" => b"plan\0grok.com\0plain".as_slice(),
                _ => return ERR_UNSUPPORTED,
            };
            (home, Some(workspace), bytes(yolo), &[][..], header)
        }
        _ => return ERR_UNSUPPORTED,
    };
    let yolo = match yolo {
        b"true" => true,
        b"false" => false,
        _ => return ERR_UNSUPPORTED,
    };
    let mut plan = PLAN.with(Output::take);
    plan.extend_from_slice(header);
    plan.extend_from_slice(b"\0GROK_HOME=");
    plan.extend_from_slice(bytes(home));
    if let Some(workspace) = workspace {
        if yolo && !argv.iter().any(|arg| bytes(arg) == b"--always-approve") {
            plan.extend_from_slice(b"\0--always-approve");
        }
        let has_workspace = argv.iter().enumerate().any(|(index, arg)| {
            let arg = bytes(arg);
            arg.starts_with(b"--cwd=") || (arg == b"--cwd" && index + 1 < argv.len())
        });
        if !has_workspace {
            plan.extend_from_slice(b"\0--cwd\0");
            plan.extend_from_slice(bytes(workspace));
        }
        if op == OP_ACP_COMMAND {
            plan.extend_from_slice(b"\0agent\0stdio");
        }
        for arg in argv {
            plan.push(0);
            plan.extend_from_slice(bytes(arg));
        }
    } else {
        plan.extend_from_slice(b"\0GROK_LOGIN_DEVICE_FLOW=true\0login\0--device-auth");
    }
    if plan.len() > FRAME_LIMIT {
        PLAN.with(|slot| slot.recycle(plan));
        return ERR_UNSUPPORTED;
    }
    unsafe { out.write(publish(plan)) };
    ERR_OK
}

thread_local! {
    static PLAN: Output = const { Output::new() };
}

/// # Safety
/// buf must be an unmodified output from this library. Only tagged plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_grok_free(buf: ApBuf) {
    if !buf.ptr.is_null()
        && buf.len >= 5
        && unsafe { std::slice::from_raw_parts(buf.ptr, 5) } == b"plan\0"
    {
        let plan = unsafe { reclaim(buf) };
        let _ = PLAN.try_with(|slot| slot.recycle(plan));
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
    let mut abi = ap_abi::info();
    assert_eq!(unsafe { libap_harness_grok_abi(&mut abi) }, ERR_OK);
    let mut handle = std::ptr::null_mut();
    assert_eq!(unsafe { libap_harness_grok_open(&mut handle) }, ERR_OK);
    let mut covered = 0;
    let limits = limits::FIXTURE.map(input);
    for (op, args) in [
        (OP_LIMITS, &limits[..]),
        (1, &[][..]),
        (2, &[]),
        (3, &[]),
        (4, &[input(b"x.ai/session/update")]),
        (5, &[input(b"session/new")]),
        (10, &[input(b"session/load")]),
        (11, &[input(b"x.ai/session/update"), input(b"true")]),
        (OP_REFUSE_TOOL, &[input(b"other__tool")]),
        (12, &[input(b"/grok"), input(b"/workspace"), input(b"true"), input(b"prompt")]),
        (13, &[input(b"/grok")]),
        (OP_STAGE_COMPANION, &[input(b"manifest")]),
        (OP_STAGE_COMPANION, &[input(b"plugin")]),
        (OP_STAGE_COMPANION, &[input(b"attribution")]),
        (OP_STAGE_MCP, &[input(b"fixture"), input(br#""tool""#), input(b""), input(b"true"), input(b"FOO"), input(br#""bar""#)]),
        (OP_STAGE_REMOTE_MCP, &[input(b"fixture"), input(br#""http://127.0.0.1:1/mcp""#), input(b""), input(b"true"), input(b"X-Fixture"), input(br#""bar""#)]),
        (OP_ACP_COMMAND, &[input(b"/grok"), input(b"/workspace"), input(b"true"), input(b"true")]),
    ] {
        let call = || {
            let mut out = input(b"");
            let status = unsafe {
                libap_harness_grok_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
            };
            if status == ERR_OK {
                unsafe { libap_harness_grok_free(out) };
            }
            status
        };
        assert_eq!(call(), ERR_OK, "warm-up op {op}");
        let before = (libap_harness_grok_alloc_count(), ap_mem::alloc_bytes());
        let status = std::hint::black_box(call());
        let after = (libap_harness_grok_alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK, "op {op}");
        assert_eq!(after, before, "op {op} allocated");
        covered |= 1 << (op - 1);
    }
    assert_eq!(abi.caps & !covered, 0, "missing fixtures for capability bits");
    libap_harness_grok_close(handle);
}
