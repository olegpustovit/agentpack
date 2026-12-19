use std::ffi::c_void;

use ap_abi::output::{publish, reclaim, Output};

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

mod staging;
mod limits;

const OP_LIMITS: u32 = 20;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_ACP_ARGS: u32 = 1;
const OP_CODE_MODE_ACP_ARGS: u32 = 2;
const OP_ACCOUNT_PROBE_ARGS: u32 = 6;
const OP_ACCOUNT_PROBE_STATUS: u32 = 7;
const OP_LAUNCH: u32 = 8;
const OP_PROMPT_STEERING: u32 = 9;
const OP_LOGIN: u32 = 10;
const OP_STAGE_COMPANION: u32 = 11;
const OP_STAGE_MCP: u32 = 12;
const OP_STAGE_REMOTE_MCP: u32 = 13;
const OP_STAGE_HOOK: u32 = 14;
const OP_STAGE_RULE: u32 = 15;
const CAP_LAUNCH: u64 = 1;
const CAP_PROMPT_STEERING: u64 = 1 << 1;
const CAP_LOGIN: u64 = 1 << 2;

const ADD_DIR: &[u8] = b"--add-dir";
const SKIP_PERMISSIONS: &[u8] = b"--dangerously-skip-permissions";
thread_local! {
    static PLAN: Output = const { Output::new() };
}

const PLAN_TAG: &[u8] = b"plan\0";
const PLAN_LIMIT: usize = 1 << 20;

fn acp_arguments(code_mode: bool) -> &'static [u8] {
    if code_mode {
        b"acp\0--agent\0agentpack-code-mode"
    } else {
        b"acp"
    }
}

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_agy_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 7;
    info.caps = CAP_LAUNCH | CAP_PROMPT_STEERING | CAP_LOGIN | (1 << (OP_STAGE_COMPANION - OP_LAUNCH)) | (1 << (OP_STAGE_MCP - OP_LAUNCH))
        | (1 << (OP_STAGE_REMOTE_MCP - OP_LAUNCH)) | (1 << (OP_STAGE_HOOK - OP_LAUNCH))
        | (1 << (OP_STAGE_RULE - OP_LAUNCH)) | (1 << (OP_LIMITS - OP_LAUNCH));
    unsafe { out.write(info) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_agy_open(out: *mut *mut c_void) -> i32 {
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

fn launch_flags<'a>(yolo: bool, argv: impl Iterator<Item = &'a [u8]>) -> (bool, bool) {
    let mut add_dir = true;
    let mut skip_permissions = yolo;
    let mut argv = argv.peekable();
    while let Some(arg) = argv.next() {
        if arg.starts_with(b"--add-dir=") || (arg == ADD_DIR && argv.peek().is_some()) {
            add_dir = false;
        }
        if arg == SKIP_PERMISSIONS {
            skip_permissions = false;
        }
    }
    (add_dir, skip_permissions)
}

fn launch_plan(input: &[ApBuf]) -> Option<ApBuf> {
    let [kind, mode, workspace, argv @ ..] = input else {
        return None;
    };
    let yolo = match unsafe { input_bytes(mode) } {
        b"yolo" => true,
        b"normal" => false,
        _ => return None,
    };
    let (header, acp) = match (unsafe { input_bytes(kind) }, argv) {
        (b"terminal", _) => (b"plan".as_slice(), None),
        (kind @ (b"acp" | b"code-acp"), []) => (
            b"plan\0true\x002s".as_slice(),
            Some(acp_arguments(kind == b"code-acp")),
        ),
        _ => return None,
    };
    let user_args = || argv.iter().map(|arg| unsafe { input_bytes(arg) });
    let (add_dir, skip) = launch_flags(yolo, user_args());
    let workspace = add_dir.then(|| [ADD_DIR, unsafe { input_bytes(workspace) }]);
    let permissions = (skip && !workspace.is_some_and(|args| args[1] == SKIP_PERMISSIONS))
        .then_some(SKIP_PERMISSIONS);
    let args = || {
        permissions
            .into_iter()
            .chain(workspace.into_iter().flatten())
            .chain(user_args())
    };
    let len = args().try_fold(header.len(), |len, arg| {
        let len = len.checked_add(1)?.checked_add(arg.len())?;
        (len <= PLAN_LIMIT && !arg.contains(&0)).then_some(len)
    })? + acp.map_or(0, |args| 1 + args.len());
    if len > PLAN_LIMIT {
        return None;
    }
    let mut plan = PLAN.with(Output::take);
    plan.reserve(len + size_of::<usize>());
    plan.extend_from_slice(header);
    for arg in args().chain(acp) {
        plan.push(0);
        plan.extend_from_slice(arg);
    }
    Some(publish(plan))
}

/// Returns read-only, NUL-separated harness plans and decisions.
///
/// # Safety
/// `out` must be null or writable for one buffer descriptor. Input descriptors and nonempty buffers must be readable. The caller must not modify output bytes.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_agy_call(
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
    if matches!(op, OP_STAGE_MCP | OP_STAGE_REMOTE_MCP | OP_STAGE_HOOK | OP_STAGE_RULE) {
        let mut config = PLAN.with(Output::take);
        let rendered = match op {
            OP_STAGE_HOOK => staging::hook(input, &mut config),
            OP_STAGE_RULE => staging::rule(input, &mut config),
            _ => staging::mcp(input, op == OP_STAGE_REMOTE_MCP, &mut config),
        };
        if rendered.is_none() {
            PLAN.with(|slot| slot.recycle(config));
            return ERR_UNSUPPORTED;
        }
        unsafe { out.write(publish(config)) };
        return ERR_OK;
    }
    let args: &[u8] = match op {
        OP_ACP_ARGS => acp_arguments(false),
        OP_CODE_MODE_ACP_ARGS => acp_arguments(true),
        3 => b"agentpack-agy-login-\0Select login method\0\r\0url",
        4 if !input.is_empty() => {
            let (mode, argv) = input.split_first().unwrap();
            match launch_flags((unsafe { input_bytes(mode) }) == b"yolo", argv.iter().map(|arg| unsafe { input_bytes(arg) })) {
                (true, true) => b"1\x001",
                (true, false) => b"1\x000",
                (false, true) => b"0\x001",
                (false, false) => b"0\x000",
            }
        }
        5 if input.len() == 1 => {
            let Ok(text) = std::str::from_utf8(unsafe { input_bytes(&input[0]) }) else {
                return ERR_FAILED;
            };
            let whitespace = [' ', '\t', '\n', '\r', '\x0c'];
            if text
                .trim_start_matches(whitespace)
                .strip_prefix('⚠')
                .is_some_and(|s| {
                    s.trim_start_matches(whitespace)
                        .starts_with("Individual quota reached")
                })
            {
                b"1"
            } else {
                b"0"
            }
        }
        OP_ACCOUNT_PROBE_ARGS if input.is_empty() => b"-p\0/usage\0--output-format\0json",
        OP_ACCOUNT_PROBE_STATUS if input.len() == 1 => {
            if unsafe { input_bytes(&input[0]) } == b"SUCCESS" {
                b"1"
            } else {
                b"0"
            }
        }
        OP_PROMPT_STEERING if input.len() == 6 => {
            let [name, meta, major, minor, patch, prerelease] = std::array::from_fn(|i| unsafe { input_bytes(&input[i]) });
            if !matches!(meta, b"true" | b"false") || !matches!(prerelease, b"true" | b"false") {
                return ERR_UNSUPPORTED;
            }
            fn number(bytes: &[u8]) -> Option<u64> {
                std::str::from_utf8(bytes).ok()?.parse().ok()
            }
            let (Some(major), Some(minor), Some(patch)) = (number(major), number(minor), number(patch)) else {
                return ERR_UNSUPPORTED;
            };
            if (name == b"Antigravity ACP Server" || meta == b"true")
                && ((major, minor, patch) > (1, 5, 0) || ((major, minor, patch) == (1, 5, 0) && prerelease == b"false"))
            {
                b"1"
            } else {
                b"0"
            }
        }
        OP_LOGIN if input.is_empty() => b"agentpack-agy-login-\0Select login method\0\r\0url\x0012s\0-p\0/usage\0--output-format\0json",
        OP_STAGE_COMPANION if input.len() == 1 => {
            let Some(contents) = staging::companion(unsafe { input_bytes(&input[0]) }) else {
                return ERR_UNSUPPORTED;
            };
            contents
        }
        _ => return ERR_UNSUPPORTED,
    };
    if op <= 3 && nin != 0 {
        return ERR_FAILED;
    }
    unsafe {
        out.write(ApBuf {
            ptr: args.as_ptr().cast_mut(),
            len: args.len(),
        });
    }
    ERR_OK
}

/// # Safety
/// buf must be an unmodified output from this library. Only tagged launch plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_agy_free(buf: ApBuf) {
    if buf.len >= PLAN_TAG.len()
        && !buf.ptr.is_null()
        && unsafe { input_bytes(&buf) }.starts_with(PLAN_TAG)
    {
        let plan = unsafe { reclaim(buf) };
        let _ = PLAN.try_with(|slot| slot.recycle(plan));
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_agy_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_agy_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{hint::black_box, ptr, slice};

    #[test]
    fn warm_calls_do_not_allocate() {
        let mut abi = ap_abi::info();
        assert_eq!(unsafe { libap_harness_agy_abi(&mut abi) }, ERR_OK);
        let mut covered = 0;
        let mut handle = ptr::null_mut();
        assert_eq!(unsafe { libap_harness_agy_open(&mut handle) }, ERR_OK);
        let mode = ApBuf {
            ptr: b"yolo".as_ptr().cast_mut(),
            len: 4,
        };
        let quota = "⚠ Individual quota reached".as_bytes();
        let message = ApBuf {
            ptr: quota.as_ptr().cast_mut(),
            len: quota.len(),
        };
        let success = ApBuf {
            ptr: b"SUCCESS".as_ptr().cast_mut(),
            len: 7,
        };
        let empty = ApBuf {
            ptr: ptr::null_mut(),
            len: 0,
        };
        fn input(bytes: &[u8]) -> ApBuf {
            ApBuf {
                ptr: bytes.as_ptr().cast_mut(),
                len: bytes.len(),
            }
        }
        let limits = limits::FIXTURE.map(input);
        for (op, input, expected) in [
            (OP_LIMITS, &limits[..], "plan\0Gemini/pro\0Gemini · Pro\075\025\0\02026-01-02T03:04:05Z\0".as_bytes()),
            (OP_ACP_ARGS, &[][..], b"acp".as_slice()),
            (OP_STAGE_COMPANION, &[input(b"manifest")], staging::companion(b"manifest").unwrap()),
            (OP_STAGE_COMPANION, &[input(b"agent")], staging::companion(b"agent").unwrap()),
            (OP_STAGE_COMPANION, &[input(b"attribution")], staging::companion(b"attribution").unwrap()),
            (OP_STAGE_MCP, &[input(br#""fixture""#), input(b"[\n  \"value\"\n]"), input(br#""tool""#), input(br#""/fixture""#), input(b"false"), input(b"")], b"plan\0{\n  \"mcpServers\": {\n    \"fixture\": {\n      \"args\": [\n        \"value\"\n      ],\n      \"command\": \"tool\",\n      \"cwd\": \"/fixture\",\n      \"disabled\": false\n    }\n  }\n}".as_slice()),
            (OP_STAGE_REMOTE_MCP, &[input(br#""fixture""#), input(b""), input(b""), input(b""), input(b"true"), input(b""), input(b""), input(b""), input(br#""http://127.0.0.1:1/mcp""#)], b"plan\0{\n  \"mcpServers\": {\n    \"fixture\": {\n      \"disabled\": true,\n      \"serverUrl\": \"http://127.0.0.1:1/mcp\"\n    }\n  }\n}".as_slice()),
            (
                OP_CODE_MODE_ACP_ARGS,
                &[],
                b"acp\0--agent\0agentpack-code-mode".as_slice(),
            ),
            (
                3,
                &[],
                b"agentpack-agy-login-\0Select login method\0\r\0url".as_slice(),
            ),
            (4, &[mode][..], b"1\x001".as_slice()),
            (5, &[message][..], b"1".as_slice()),
            (
                OP_ACCOUNT_PROBE_ARGS,
                &[],
                b"-p\0/usage\0--output-format\0json".as_slice(),
            ),
            (OP_ACCOUNT_PROBE_STATUS, &[success], b"1".as_slice()),
            (OP_ACCOUNT_PROBE_STATUS, &[empty], b"0".as_slice()),
            (OP_STAGE_RULE, &[input(b"1"), input(b"Always review"), input(b""), input(b"Always.")], b"plan\0---\ndescription: Always review\ntrigger: always_on\n---\n\nAlways.\n".as_slice()),
            (OP_STAGE_RULE, &[input(b"0"), input(b"Review Go code"), input(br#""**/*.go""#), input(b"\nCheck the code.\n")], b"plan\0---\ndescription: Review Go code\ntrigger: glob\nglobs: \"**/*.go\"\n---\n\nCheck the code.\n".as_slice()),
            (OP_STAGE_RULE, &[input(b"0"), input(b"Review changes"), input(b""), input(b"")], b"plan\0---\ndescription: Review changes\ntrigger: model_decision\n---\n\n".as_slice()),
            (OP_STAGE_RULE, &[input(b"0"), input(b""), input(b""), input(b"")], b"plan\0---\ndescription: \"\"\ntrigger: manual\n---\n\n".as_slice()),
            (OP_STAGE_HOOK, &[input(b"/ap"), input(b"PermissionRequest"), input(b"/a b/#hooks")], b"plan\0PreToolUse\0grouped\0/ap hook-exec dispatch --target agy --event PermissionRequest --specs-dir '/a b/#hooks'".as_slice()),
            (
                OP_PROMPT_STEERING,
                &[input(b"Antigravity ACP Server"), input(b"false"), input(b"1"), input(b"5"), input(b"0"), input(b"false")],
                b"1".as_slice(),
            ),
            (OP_LAUNCH, &[input(b"code-acp"), input(b"yolo"), input(b"/w")], b"plan\0true\x002s\0--dangerously-skip-permissions\0--add-dir\0/w\0acp\0--agent\0agentpack-code-mode".as_slice()),
            (OP_LOGIN, &[], b"agentpack-agy-login-\0Select login method\0\r\0url\x0012s\0-p\0/usage\0--output-format\0json".as_slice()),
        ] {
            let call = || unsafe {
                let mut out = ApBuf { ptr: ptr::null_mut(), len: 0 };
                let status = libap_harness_agy_call(
                    handle,
                    black_box(op),
                    input.as_ptr(),
                    input.len(),
                    &mut out,
                    1,
                );
                assert_eq!(status, ERR_OK, "op {op}");
                assert_eq!(slice::from_raw_parts(out.ptr, out.len), expected);
                libap_harness_agy_free(out);
            };
            call();
            let before = (libap_harness_agy_alloc_count(), ap_mem::alloc_bytes());
            call();
            assert_eq!((libap_harness_agy_alloc_count(), ap_mem::alloc_bytes()), before, "op {op} allocated");
            if op >= OP_LAUNCH {
                covered |= 1 << (op - OP_LAUNCH);
            }
        }
        assert_eq!(abi.caps & !covered, 0, "missing fixtures for capability bits");
        libap_harness_agy_close(handle);
    }
}
