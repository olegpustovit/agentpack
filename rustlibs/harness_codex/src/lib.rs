use std::ffi::c_void;

use ap_abi::{
    output::{publish, reclaim, Output},
    AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED,
};
use std::io::Write;

mod agents;
mod limits;
mod staging;

thread_local! {
    static PLAN: Output = const { Output::new() };
}

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_LIMITS: u32 = 11;
const OP_ACP_BOOTSTRAP: u32 = 12;
const OP_RENDER_AGENT: u32 = 13;
const OP_STAGE_CONFIG: u32 = 14;
const OP_STAGE_MCP: u32 = 15;
const OP_STAGE_REMOTE_MCP: u32 = 16;
const OP_STAGE_HOOK: u32 = 17;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_codex_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 10;
    info.caps = (1 << (OP_LIMITS - 1))
        | (1 << (OP_ACP_BOOTSTRAP - 1))
        | (1 << (OP_RENDER_AGENT - 1))
        | (1 << (OP_STAGE_CONFIG - 1))
        | (1 << (OP_STAGE_MCP - 1))
        | (1 << (OP_STAGE_REMOTE_MCP - 1))
        | (1 << (OP_STAGE_HOOK - 1));
    unsafe { out.write(info) };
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
    if op == 4 {
        return unsafe { terminal_plan(input, out) };
    }
    if let (OP_RENDER_AGENT, [name, description, instructions]) = (op, input) {
        return unsafe { agents::render(input_bytes(name), input_bytes(description), input_bytes(instructions), out) };
    }
    if let (OP_STAGE_CONFIG, [native_home]) = (op, input) {
        return unsafe { staging::render(input_bytes(native_home), out) };
    }
    if op == OP_STAGE_MCP {
        return unsafe { staging::local_mcp(input, out) };
    }
    if op == OP_STAGE_REMOTE_MCP {
        return unsafe { staging::remote_mcp(input, out) };
    }
    if let (OP_STAGE_HOOK, [exe, event, kind, path]) = (op, input) {
        let fields = [exe, event, kind, path].map(|arg| unsafe { input_bytes(arg) });
        let mut bytes = PLAN.with(Output::take);
        if !staging::hook(fields, &mut bytes) {
            PLAN.with(|slot| slot.recycle(bytes));
            return ERR_UNSUPPORTED;
        }
        unsafe { out.write(publish(bytes)) };
        return ERR_OK;
    }
    let output: &[u8] = match (op, input) {
        (1, argv) => match unsafe { approval_index(argv) } {
            Some(0) => b"before",
            Some(_) => b"after",
            None => b"none",
        },
        (2, []) => b"login\0--device-auth",
        (3, [name, capacity]) => retry_title(unsafe { input_bytes(name) }, unsafe { input_bytes(capacity) } == b"capacity"),
        (5, [action]) => match unsafe { input_bytes(action) } {
            b"device" => b"login\0--device-auth\0CODEX_HOME=\0cli_auth_credentials_store = \"file\"\n",
            b"status" => b"login\0status",
            _ => return ERR_UNSUPPORTED,
        },
        (6 | OP_ACP_BOOTSTRAP, [replace, code]) => {
            let Some(policy) = acp_policy(op, unsafe { input_bytes(replace) }, unsafe { input_bytes(code) }) else {
                return ERR_UNSUPPORTED;
            };
            policy
        }
        (7, [name, capacity, message]) => {
            let title = retry_title(unsafe { input_bytes(name) }, unsafe { input_bytes(capacity) } == b"capacity");
            if message.len > MAX_PLAN {
                return ERR_UNSUPPORTED;
            }
            if let Some((attempt, limit)) = retry_attempt(unsafe { input_bytes(message) }) {
                let mut bytes = PLAN.with(Output::take);
                bytes.extend_from_slice(b"plan");
                for field in [title, attempt, limit] {
                    bytes.push(0);
                    bytes.extend_from_slice(field);
                }
                return unsafe { write_plan(bytes, out) };
            }
            title
        }
        (8, []) => br#"{"apply_patch_tool_type":null,"shell_type":"disabled","tool_mode":"direct","use_responses_lite":false}"#,
        (9, argv) => match unsafe { command(argv) }.0 {
            b"agents" | b"exec" | b"e" | b"review" | b"login" | b"mcp" | b"plugin" | b"app-server"
            | b"remote-control" | b"completion" | b"update" | b"doctor" | b"sandbox" | b"debug"
            | b"apply" | b"a" | b"queue" | b"archive" | b"delete" | b"migrate-rollouts" | b"unarchive"
            | b"cloud" | b"exec-server" | b"features" | b"help" | b"tcp-tunnel" => b"restore",
            _ => b"logout",
        },
        (10, [kind]) => rollout_field(unsafe { input_bytes(kind) }),
        (10, [kind, length]) => {
            let Ok(length) = std::str::from_utf8(unsafe { input_bytes(length) })
                .unwrap_or("")
                .parse::<usize>()
            else {
                return ERR_UNSUPPORTED;
            };
            if length <= 1 << 20 || rollout_field(unsafe { input_bytes(kind) }) == b"skip" {
                b"skip"
            } else {
                let mut message = PLAN.with(Output::take);
                write!(message, "plan\0Oversized tool input ({length} characters) was removed during recovery and was not applied by recovery. See the original tool output for execution status. Use smaller chunks or files.").unwrap();
                return unsafe { write_plan(message, out) };
            }
        }
        (OP_LIMITS, []) => limits::REQUEST,
        (OP_LIMITS, fields) => {
            let Some(plan) = (unsafe { limits::project(fields) }) else {
                return ERR_UNSUPPORTED;
            };
            return unsafe { write_plan(plan, out) };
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

const MAX_PLAN: usize = 1 << 20;
const YOLO: &[u8] = b"--dangerously-bypass-approvals-and-sandbox";

fn acp_policy(op: u32, replace: &[u8], code: &[u8]) -> Option<&'static [u8]> {
    macro_rules! fields {
        ($header:literal) => {
            match (replace, code) {
                (b"true", b"true") => concat!($header, "CODEX_HOME=\0CODEX_CONFIG=\0agents.enabled\0model_catalog_json\0mcp_servers.\0.enabled"),
                (b"true", b"false") => concat!($header, "CODEX_HOME=\0CODEX_CONFIG=\0agents.enabled\0\0mcp_servers.\0.enabled"),
                (b"false", b"true") => concat!($header, "CODEX_HOME=\0CODEX_CONFIG=\0\0model_catalog_json\0mcp_servers.\0.enabled"),
                (b"false", b"false") => concat!($header, "CODEX_HOME=\0CODEX_CONFIG=\0\0\0mcp_servers.\0.enabled"),
                _ => return None,
            }
        };
    }
    let response = if op == OP_ACP_BOOTSTRAP {
        fields!("@agentclientprotocol/codex-acp@2.8.0\0false\0true\0")
    } else {
        fields!("")
    };
    Some(response.as_bytes())
}

fn rollout_field(kind: &[u8]) -> &'static [u8] {
    match kind {
        b"function_call" => b"/arguments",
        b"custom_tool_call" => b"/input",
        _ => b"skip",
    }
}

unsafe fn approval_index(args: &[ApBuf]) -> Option<usize> {
    if args
        .iter()
        .any(|arg| matches!(unsafe { input_bytes(arg) }, YOLO | b"--yolo"))
    {
        return None;
    }
    Some(usize::from(args.first().is_some_and(|arg| {
        !unsafe { input_bytes(arg) }.starts_with(b"-")
    })))
}

unsafe fn command(args: &[ApBuf]) -> (&[u8], &[ApBuf]) {
    let mut remaining = args;
    while let Some((arg, tail)) = remaining.split_first() {
        remaining = tail;
        let arg = unsafe { input_bytes(arg) };
        match arg {
            b"--" => break,
            b"-c"
            | b"--config"
            | b"--enable"
            | b"--disable"
            | b"--remote"
            | b"--remote-auth-token-env"
            | b"-i"
            | b"--image"
            | b"-m"
            | b"--model"
            | b"--local-provider"
            | b"-p"
            | b"--profile"
            | b"-s"
            | b"--sandbox"
            | b"-C"
            | b"--cd"
            | b"--add-dir"
            | b"-a"
            | b"--ask-for-approval" => {
                remaining = tail.get(1..).unwrap_or_default();
            }
            _ if !arg.starts_with(b"-") => return (arg, tail),
            _ => {}
        }
    }
    (b"", &[])
}

unsafe fn terminal_plan(input: &[ApBuf], out: *mut ApBuf) -> i32 {
    let [yolo, args @ ..] = input else {
        return ERR_UNSUPPORTED;
    };
    let index = match unsafe { input_bytes(yolo) } {
        b"true" => unsafe { approval_index(args) },
        b"false" => None,
        _ => return ERR_UNSUPPORTED,
    };
    let (subcommand, tail) = unsafe { command(args) };
    let header = if subcommand == b"login" && unsafe { command(tail) }.0 != b"status" {
        b"plan\0login\0CODEX_HOME=".as_slice()
    } else {
        b"plan\0normal\0CODEX_HOME="
    };
    let fixed = header.len() + index.map_or(0, |_| YOLO.len() + 1);
    let Some(size) = args.iter().try_fold(fixed, |total, arg| {
        total.checked_add(arg.len)?.checked_add(1)
    }) else {
        return ERR_UNSUPPORTED;
    };
    if size > MAX_PLAN
        || args
            .iter()
            .any(|arg| unsafe { input_bytes(arg) }.contains(&0))
    {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = PLAN.with(Output::take);
    buffer.reserve(size + size_of::<usize>());
    buffer.extend_from_slice(header);
    for (i, arg) in args.iter().enumerate() {
        if index == Some(i) {
            buffer.push(0);
            buffer.extend_from_slice(YOLO);
        }
        buffer.push(0);
        buffer.extend_from_slice(unsafe { input_bytes(arg) });
    }
    if index == Some(args.len()) {
        buffer.push(0);
        buffer.extend_from_slice(YOLO);
    }
    unsafe { write_plan(buffer, out) }
}

fn retry_title(name: &[u8], capacity: bool) -> &'static [u8] {
    if capacity {
        return b"Model at capacity";
    }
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

fn retry_attempt(message: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut segments = message.split(|&byte| byte == b'/');
    let mut before = segments.next()?;
    for after in segments {
        let start = before
            .iter()
            .rposition(|byte| !byte.is_ascii_digit())
            .map_or(0, |i| i + 1);
        let end = after
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(after.len());
        if start < before.len() && end != 0 {
            return Some((&before[start..], &after[..end]));
        }
        before = after;
    }
    None
}

unsafe fn write_plan(bytes: Vec<u8>, out: *mut ApBuf) -> i32 {
    if bytes.len() > MAX_PLAN {
        PLAN.with(|slot| slot.recycle(bytes));
        return ERR_UNSUPPORTED;
    }
    unsafe { out.write(publish(bytes)) };
    ERR_OK
}

/// # Safety
/// buf must be an unmodified output from this library. Only tagged plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_codex_free(buf: ApBuf) {
    if buf.ptr.is_null() {
        return;
    }
    let bytes = unsafe { input_bytes(&buf) };
    if bytes.starts_with(agents::TAG) {
        unsafe { agents::free(buf) };
    } else if bytes.starts_with(staging::TAG) {
        unsafe { staging::free(buf) };
    } else if bytes.starts_with(b"plan\0") {
        let mut bytes = unsafe { reclaim(buf) };
        bytes.fill(0);
        let _ = PLAN.try_with(|slot| slot.recycle(bytes));
    }
}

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
    let mut abi = ap_abi::info();
    assert_eq!(unsafe { libap_harness_codex_abi(&mut abi) }, ERR_OK);
    let mut handle = std::ptr::null_mut();
    assert_eq!(unsafe { libap_harness_codex_open(&mut handle) }, ERR_OK);
    let mut covered = 0;
    let limit_window = limits::FIXTURE.map(input);
    for (op, args) in [
        (OP_LIMITS, &limit_window[..]),
        (1, &[input(b"exec")][..]),
        (2, &[]),
        (3, &[input(b"rateLimitExceeded"), input(b"")]),
        (4, &[input(b"true"), input(b"exec"), input(b"test")]),
        (5, &[input(b"device")]),
        (6, &[input(b"true"), input(b"true")]),
        (
            7,
            &[
                input(b"rateLimitExceeded"),
                input(b""),
                input(b"reconnecting"),
            ],
        ),
        (8, &[]),
        (9, &[input(b"mcp"), input(b"logout")]),
        (10, &[input(b"function_call")]),
        (7, &[input(b"rateLimitExceeded"), input(b""), input(b"retry /1/5")]),
        (10, &[input(b"custom_tool_call"), input(b"1048576")]),
        (10, &[input(b"custom_tool_call"), input(b"1048577")]),
        (11, &[]),
        (OP_ACP_BOOTSTRAP, &[input(b"true"), input(b"true")]),
        (OP_RENDER_AGENT, &[input(b"check"), input(b"Check work"), input(b"Check it.\n")]),
        (OP_STAGE_CONFIG, &[input(b"/tmp/home/.codex")]),
        (OP_STAGE_HOOK, &[input(b"/ap"), input(b"SessionStart"), input(b"command"), input(b"/tmp/home/spec.json")]),
        (
            OP_STAGE_REMOTE_MCP,
            &[
                input(b"fixture"), input(b"http://127.0.0.1:1/mcp"), input(b"true"),
                input(b"fixture"), input(b"1222"), input(b"2"), input(b"read"), input(b"write"),
                input(b"X-Fixture"), input(b"value"),
            ],
        ),
        (
            OP_STAGE_MCP,
            &[
                input(b"fixture"),
                input(b"echo"),
                input(b"/tmp"),
                input(b"true"),
                input(b"true"),
                input(b"1"),
                input(b"value"),
                input(b"VAR"),
                input(b"value"),
            ],
        ),
    ] {
        let call = || {
            let mut out = input(b"");
            let status = unsafe {
                libap_harness_codex_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
            };
            if status == ERR_OK {
                unsafe { libap_harness_codex_free(out) };
            }
            status
        };
        assert_eq!(call(), ERR_OK, "warm-up op {op}");
        let before = (libap_harness_codex_alloc_count(), ap_mem::alloc_bytes());
        let status = std::hint::black_box(call());
        let after = (libap_harness_codex_alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK, "op {op}");
        assert_eq!(after, before, "op {op} allocated");
        covered |= 1 << (op - 1);
    }
    assert_eq!(abi.caps & !covered, 0, "missing fixtures for capability bits");
    let mut out = input(b"");
    for (op, args, expected) in [
        (4, &[input(b"true"), input(b"login"), input(b"status")][..], &b"plan\0normal\0CODEX_HOME=\0login\0--dangerously-bypass-approvals-and-sandbox\0status"[..]),
        (4, &[input(b"false"), input(b"-c"), input(b"x=y"), input(b"login"), input(b"")][..], &b"plan\0login\0CODEX_HOME=\0-c\0x=y\0login\0"[..]),
        (7, &[input(b"rateLimitExceeded"), input(b""), input(b"retry /1/5")][..], &b"plan\0Rate limited\01\05"[..]),
    ] {
        let status = unsafe { libap_harness_codex_call(handle, op, args.as_ptr(), args.len(), &mut out, 1) };
        assert_eq!(status, ERR_OK);
        assert_eq!(unsafe { input_bytes(&out) }, expected);
        unsafe { libap_harness_codex_free(out) };
        out = input(b"");
    }
    libap_harness_codex_close(handle);
}
