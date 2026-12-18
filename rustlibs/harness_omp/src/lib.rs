use std::ffi::c_void;

use ap_abi::output::{publish, reclaim, Output};

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

mod staging;
mod limits;

const OP_LIMITS: u32 = 20;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_STEERING_META_SOURCE: u32 = 5;
const OP_LAUNCH: u32 = 7;
const OP_LOGIN: u32 = 8;
const OP_ACCOUNT: u32 = 9;
const OP_STAGE_COMPANION: u32 = 10;
const OP_STAGE_MCP: u32 = 11;
const OP_STAGE_REMOTE_MCP: u32 = 12;
const OP_STAGE_HOOK: u32 = 13;
const CAP_LAUNCH: u64 = 1;
const CAP_LOGIN: u64 = 1 << 1;
const CAP_ACCOUNT: u64 = 1 << 2;
thread_local! {
    static PLAN: Output = const { Output::new() };
}

const PLAN_TAG: &[u8] = b"plan\0";
const PLAN_LIMIT: usize = 1 << 20;
const TOOLS: &[u8] = b"--tools=todo,web_search";
const TOOLS_WITH_TASK: &[u8] = b"--tools=todo,web_search,task";

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_omp_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 7;
    info.caps = CAP_LAUNCH | CAP_LOGIN | CAP_ACCOUNT
        | (1 << (OP_STAGE_COMPANION - OP_LAUNCH)) | (1 << (OP_STAGE_MCP - OP_LAUNCH))
        | (1 << (OP_STAGE_REMOTE_MCP - OP_LAUNCH)) | (1 << (OP_STAGE_HOOK - OP_LAUNCH)) | (1 << (OP_LIMITS - OP_LAUNCH));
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

fn login_plan(provider: &[u8]) -> &'static [u8] {
    match provider {
        b"anthropic" => b"url\0login\0anthropic",
        b"openai-codex" => b"url\0login\0openai-codex",
        b"google-gemini-cli" => b"url\0login\0google-gemini-cli",
        b"openrouter" => b"url\0login\0openrouter",
        _ => b"invalid",
    }
}

fn launch_plan(input: &[ApBuf]) -> Option<ApBuf> {
    let [kind, root, overlay, yolo, argv @ ..] = input else {
        return None;
    };
    let root = unsafe { input_bytes(root) };
    let overlay = unsafe { input_bytes(overlay) };
    let yolo = match unsafe { input_bytes(yolo) } {
        b"true" => Some(b"--yolo".as_slice()),
        b"false" => None,
        _ => return None,
    };
    let acp: &[&[u8]] = match (unsafe { input_bytes(kind) }, argv) {
        (b"terminal", _) => &[],
        (b"acp", []) => &[b"acp"],
        (b"code-acp", []) => &[b"acp", TOOLS],
        (b"code-acp-with-task", []) => &[b"acp", TOOLS_WITH_TASK],
        _ => return None,
    };
    let trailing = || {
        argv.iter()
            .map(|arg| unsafe { input_bytes(arg) })
            .chain(acp.iter().copied())
    };
    let overlay = (!overlay.is_empty() && !trailing().any(|arg| arg == overlay))
        .then_some([b"--config".as_slice(), overlay]);
    let args = || {
        [b"--plugin-dir".as_slice(), root]
            .into_iter()
            .chain(overlay.into_iter().flatten())
            .chain(yolo)
            .chain(trailing())
    };
    let len = args().try_fold(PLAN_TAG.len() - 1, |len, arg| {
        let len = len.checked_add(1)?.checked_add(arg.len())?;
        (len <= PLAN_LIMIT && !arg.contains(&0)).then_some(len)
    })?;
    let mut plan = PLAN.with(Output::take);
    plan.reserve(len + size_of::<usize>());
    plan.extend_from_slice(b"plan");
    for arg in args() {
        plan.push(0);
        plan.extend_from_slice(arg);
    }
    Some(publish(plan))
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
    if op == OP_LIMITS {
        let Some(window) = limits::project(input) else { return ERR_UNSUPPORTED; };
        unsafe { out.write(window) };
        return ERR_OK;
    }
    if op == OP_LAUNCH {
        let Some(plan) = launch_plan(input) else {
            return ERR_UNSUPPORTED;
        };
        unsafe { out.write(plan) };
        return ERR_OK;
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
        (OP_STAGE_HOOK, [event]) => staging::hook(unsafe { input_bytes(event) }),
        (1, []) => b"--plugin-dir\0--config\0--yolo",
        (2, [provider]) => {
            if login_plan(unsafe { input_bytes(provider) }) == b"invalid" {
                b"invalid"
            } else {
                b"login\0url"
            }
        }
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
        (OP_LOGIN, [provider]) => login_plan(unsafe { input_bytes(provider) }),
        (OP_ACCOUNT, []) => b"20s\0models\0--json\0--no-extensions",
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

/// # Safety
/// buf must be an unmodified output from this library. Only tagged responses are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_omp_free(buf: ApBuf) {
    if buf.len >= PLAN_TAG.len()
        && !buf.ptr.is_null()
        && unsafe { input_bytes(&buf) }.starts_with(PLAN_TAG)
    {
        let plan = unsafe { reclaim(buf) };
        let _ = PLAN.try_with(|slot| slot.recycle(plan));
    }
}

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
    let mut abi = ap_abi::info();
    assert_eq!(unsafe { libap_harness_omp_abi(&mut abi) }, ERR_OK);
    let mut handle = std::ptr::null_mut();
    assert_eq!(unsafe { libap_harness_omp_open(&mut handle) }, ERR_OK);
    let mut covered = 0;
    let limits = limits::FIXTURE.map(input);
    for (op, args) in [
        (OP_LIMITS, &limits[..]),
        (1, &[][..]),
        (2, &[input(b"anthropic")]),
        (3, &[]),
        (4, &[input(b"session/prompt")]),
        (OP_STEERING_META_SOURCE, &[input(b"true"), input(b"true")]),
        (OP_STEERING_META_SOURCE, &[input(b"true"), input(b"false")]),
        (OP_STEERING_META_SOURCE, &[input(b"false"), input(b"true")]),
        (OP_STEERING_META_SOURCE, &[input(b"false"), input(b"false")]),
        (
            6,
            &[
                input(b"session/prompt"),
                input(b"true"),
                input(b"false"),
                input(b"false"),
                input(b"true"),
            ],
        ),
        (OP_LOGIN, &[input(b"anthropic")]),
        (OP_ACCOUNT, &[]),
        (OP_STAGE_COMPANION, &[input(b"manifest")]),
        (OP_STAGE_HOOK, &[input(b"script")]),
        (OP_STAGE_HOOK, &[input(b"PreToolUse")]),
        (OP_STAGE_COMPANION, &[input(b"attribution")]),
        (OP_STAGE_MCP, &[input(br#""fixture""#), input(b""), input(br#""tool""#), input(br#""/fixture""#), input(b"false"), input(b""), input(br#""stdio""#)]),
        (OP_STAGE_REMOTE_MCP, &[input(br#""fixture""#), input(b""), input(b""), input(b""), input(b"false"), input(b""), input(br#"{"X-Fixture":"value"}"#), input(br#"{"clientId":"fixture"}"#), input(br#""http""#), input(br#""http://127.0.0.1:1/mcp""#)]),
        (OP_LAUNCH, &[input(b"code-acp-with-task"), input(b"/bundle"), input(b"/overlay"), input(b"true")]),
    ] {
        let call = || {
            let mut out = input(b"");
            let status = unsafe {
                libap_harness_omp_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
            };
            if status == ERR_OK {
                unsafe { libap_harness_omp_free(out) };
            }
            status
        };
        assert_eq!(call(), ERR_OK, "warm-up op {op}");
        let before = (libap_harness_omp_alloc_count(), ap_mem::alloc_bytes());
        let status = std::hint::black_box(call());
        let after = (libap_harness_omp_alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK, "op {op}");
        assert_eq!(after, before, "op {op} allocated");
        if op >= OP_LAUNCH {
            covered |= 1 << (op - OP_LAUNCH);
        }
    }
    assert_eq!(abi.caps & !covered, 0, "missing fixtures for capability bits");
    assert_launch_response();
    libap_harness_omp_close(handle);
}

#[cfg(test)]
fn assert_launch_response() {
    let args = [
        b"code-acp-with-task".as_slice(),
        b"/bundle",
        b"/overlay",
        b"true",
    ]
    .map(|arg| ApBuf {
        ptr: arg.as_ptr().cast_mut(),
        len: arg.len(),
    });
    let expected = b"plan\0--plugin-dir\0/bundle\0--config\0/overlay\0--yolo\0acp\0--tools=todo,web_search,task";
    let mut out = ApBuf {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    let status = unsafe {
        libap_harness_omp_call(
            std::ptr::dangling_mut(),
            OP_LAUNCH,
            args.as_ptr(),
            args.len(),
            &mut out,
            1,
        )
    };
    assert_eq!(status, ERR_OK);
    assert_eq!(unsafe { input_bytes(&out) }, expected);
    unsafe { libap_harness_omp_free(out) };
}
