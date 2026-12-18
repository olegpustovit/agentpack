use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};
use ap_abi::output::{publish, reclaim, Output};

mod staging;
mod limits;

const OP_LIMITS: u32 = 20;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_LAUNCH: u32 = 5;
const OP_LOGIN: u32 = 6;
const OP_ACCOUNT: u32 = 7;
const OP_CHILD_UPDATES: u32 = 8;
const OP_CODE_MODE_TOOLS: u32 = 9;
const OP_STAGE_COMPANION: u32 = 10;
const OP_STAGE_MCP: u32 = 11;
const OP_STAGE_REMOTE_MCP: u32 = 12;
const OP_STAGE_HOOK: u32 = 13;
const OP_STAGE_LSP: u32 = 14;
const MCP_TAG: &[u8] = b"mcp\0";
const LSP_TAG: &[u8] = b"lsp\0";
thread_local! {
    static MCP_CONFIG: Output = const { Output::new() };
}

fn boolean(value: &[u8]) -> Option<bool> {
    match value {
        b"true" => Some(true),
        b"false" => Some(false),
        _ => None,
    }
}

fn launch_policy(
    major: &[u8],
    alternate: bool,
    yolo: bool,
    code_mode: bool,
) -> Option<&'static [u8]> {
    let (config_dir, read_pack, merge_skills) = match major {
        b"0" => (true, alternate, false),
        b"1" => (false, true, false),
        b"2" => (false, alternate, true),
        _ => return None,
    };
    let inline = read_pack || yolo || code_mode;
    let flags = (config_dir as usize)
        | ((read_pack as usize) << 1)
        | ((inline as usize) << 2)
        | ((merge_skills as usize) << 3);
    Some(&b"0123456789abcdef"[flags..=flags])
}

fn login_policy(major: &[u8], provider: &[u8]) -> Option<&'static [u8]> {
    let output: &[u8] = match (major, provider) {
        (b"2", b"openai") => b"url\0ogin method\0\0auth\0login",
        (b"2", b"github-copilot") => b"device\0ogin method\0GitHub deployment type\0auth\0login",
        (b"2", b"xai") => b"device\0ogin method\0\0auth\0login",
        (b"0" | b"1" | b"-1", b"openai") => b"url\0ogin method\0\0auth\0login\0--provider",
        (b"0" | b"1" | b"-1", b"github-copilot") => {
            b"device\0ogin method\0GitHub deployment type\0auth\0login\0--provider"
        }
        (b"0" | b"1" | b"-1", b"xai") => b"device\0ogin method\0\0auth\0login\0--provider",
        _ => return None,
    };
    Some(output)
}

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_opencode_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 7;
    info.caps = 0b111111
        | (1 << (OP_STAGE_MCP - OP_LAUNCH))
        | (1 << (OP_STAGE_REMOTE_MCP - OP_LAUNCH))
        | (1 << (OP_STAGE_HOOK - OP_LAUNCH))
        | (1 << (OP_STAGE_LSP - OP_LAUNCH))
        | (1 << (OP_LIMITS - OP_LAUNCH));
    unsafe { out.write(info) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_opencode_open(out: *mut *mut c_void) -> i32 {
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
pub unsafe extern "C" fn libap_harness_opencode_call(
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
    if matches!(op, OP_STAGE_MCP | OP_STAGE_REMOTE_MCP | OP_STAGE_LSP) {
        let [endpoint, options, enabled, variables] = input else {
            return ERR_UNSUPPORTED;
        };
        let fields = [endpoint, options, enabled, variables].map(|buf| unsafe { input_bytes(buf) });
        let mut config = MCP_CONFIG.with(Output::take);
        let rendered = if op == OP_STAGE_LSP {
            staging::lsp(fields, &mut config)
        } else {
            staging::mcp(fields, op == OP_STAGE_REMOTE_MCP, &mut config)
        };
        if rendered.is_none() {
            MCP_CONFIG.with(|slot| slot.recycle(config));
            return ERR_UNSUPPORTED;
        }
        unsafe { out.write(publish(config)) };
        return ERR_OK;
    }
    let output: &[u8] = match (op, input) {
        (OP_STAGE_HOOK, [event]) => staging::hook(unsafe { input_bytes(event) }),
        (1, []) => b"OPENCODE_CONFIG_DIR=\0OPENCODE_CONFIG_CONTENT=",
        (2, [major]) if (unsafe { input_bytes(major) }) == b"2" => b"auth\0login",
        (2, [_]) => b"auth\0login\0--provider",
        (3, []) => b"acp\0opencode/child-session-updates",
        (4, [first, second, third, fourth]) => [first, second, third, fourth]
            .iter()
            .zip([b"0", b"1", b"2", b"3"])
            .find_map(|(arg, index)| (arg.len != 0).then_some(index))
            .unwrap_or(b"-"),
        (OP_LAUNCH, [major, alternate, yolo, code_mode]) => {
            let [alternate, yolo, code_mode] =
                [alternate, yolo, code_mode].map(|field| boolean(unsafe { input_bytes(field) }));
            let [Some(alternate), Some(yolo), Some(code_mode)] = [alternate, yolo, code_mode]
            else {
                return ERR_UNSUPPORTED;
            };
            let Some(policy) =
                launch_policy(unsafe { input_bytes(major) }, alternate, yolo, code_mode)
            else {
                return ERR_UNSUPPORTED;
            };
            policy
        }
        (OP_LOGIN, [major, provider]) => {
            let Some(policy) = login_policy(unsafe { input_bytes(major) }, unsafe {
                input_bytes(provider)
            }) else {
                return ERR_UNSUPPORTED;
            };
            policy
        }
        (OP_ACCOUNT, []) => b"15s\0auth\0list\0--format\0json",
        (OP_CHILD_UPDATES, [array]) => match boolean(unsafe { input_bytes(array) }) {
            Some(true) => b"collect",
            Some(false) => b"drop",
            None => return ERR_UNSUPPORTED,
        },
        (OP_CODE_MODE_TOOLS, []) => b"bash\0read\0glob\0grep\0list\0edit",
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
/// buf must be an unmodified response from this library. Only tagged responses are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_opencode_free(buf: ApBuf) {
    if !buf.ptr.is_null() && [MCP_TAG, LSP_TAG].iter().any(|tag| unsafe { input_bytes(&buf) }.starts_with(tag)) {
        let config = unsafe { reclaim(buf) };
        let _ = MCP_CONFIG.try_with(|slot| slot.recycle(config));
    } else {
        limits::free(buf);
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_opencode_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_opencode_alloc_count() -> u64 {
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
    assert_eq!(unsafe { libap_harness_opencode_abi(&mut abi) }, ERR_OK);
    let mut handle = std::ptr::null_mut();
    assert_eq!(unsafe { libap_harness_opencode_open(&mut handle) }, ERR_OK);
    let mut covered = 0;
    let limits = limits::FIXTURE.map(input);
    for (op, args) in [
        (OP_LIMITS, &limits[..]),
        (1, &[][..]),
        (2, &[input(b"2")]),
        (3, &[]),
        (4, &[input(b""), input(b""), input(b"id"), input(b"other")]),
        (
            OP_LAUNCH,
            &[input(b"2"), input(b"true"), input(b"false"), input(b"true")],
        ),
        (OP_LOGIN, &[input(b"1"), input(b"github-copilot")]),
        (OP_ACCOUNT, &[]),
        (OP_CHILD_UPDATES, &[input(b"true")]),
        (OP_CODE_MODE_TOOLS, &[]),
        (OP_STAGE_COMPANION, &[input(b"config")]),
        (OP_STAGE_COMPANION, &[input(b"instructions")]),
        (OP_STAGE_COMPANION, &[input(b"plugin")]),
        (OP_STAGE_HOOK, &[input(b"PreToolUse")]),
        (OP_STAGE_MCP, &[input(br#"["tool","arg"]"#), input(br#""/fixture""#), input(b"false"), input(br#"{"FOO":"bar"}"#)]),
        (OP_STAGE_REMOTE_MCP, &[input(br#""http://127.0.0.1:1/mcp""#), input(br#"{"clientId":"fixture"}"#), input(b"true"), input(br#"{"X-Fixture":"bar"}"#)]),
        (OP_STAGE_LSP, &[input(br#"["serve","--stdio"]"#), input(br#"[".go"]"#), input(br#"{"CACHE":"fixture"}"#), input(br#"{"index":true}"#)]),
    ] {
        let call = || {
            let mut out = input(b"");
            let status = unsafe {
                libap_harness_opencode_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
            };
            if status == ERR_OK {
                unsafe { libap_harness_opencode_free(out) };
            }
            status
        };
        assert_eq!(call(), ERR_OK, "warm-up op {op}");
        let before = (libap_harness_opencode_alloc_count(), ap_mem::alloc_bytes());
        let status = std::hint::black_box(call());
        let after = (libap_harness_opencode_alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK, "op {op}");
        assert_eq!(after, before, "op {op} allocated");
        if op >= OP_LAUNCH {
            covered |= 1 << (op - OP_LAUNCH);
        }
    }
    assert_eq!(
        abi.caps & !covered,
        0,
        "missing fixtures for capability bits"
    );
    libap_harness_opencode_close(handle);
}
