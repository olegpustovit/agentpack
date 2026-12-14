use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_ACP_ARGS: u32 = 1;
const OP_CODE_MODE_ACP_ARGS: u32 = 2;
const OP_ACCOUNT_PROBE_ARGS: u32 = 6;
const OP_ACCOUNT_PROBE_STATUS: u32 = 7;
const OP_LAUNCH: u32 = 8;
const OP_PROMPT_STEERING: u32 = 9;
const OP_LOGIN: u32 = 10;
const CAP_LAUNCH: u64 = 1;
const CAP_PROMPT_STEERING: u64 = 1 << 1;
const CAP_LOGIN: u64 = 1 << 2;

const ADD_DIR: &[u8] = b"--add-dir";
const SKIP_PERMISSIONS: &[u8] = b"--dangerously-skip-permissions";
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
    info.abi_minor = 1;
    info.caps = CAP_LAUNCH | CAP_PROMPT_STEERING | CAP_LOGIN;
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

fn launch_plan(input: &[ApBuf]) -> Option<Box<[u8]>> {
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
    let mut plan = Vec::with_capacity(len);
    plan.extend_from_slice(header);
    for arg in args().chain(acp) {
        plan.push(0);
        plan.extend_from_slice(arg);
    }
    Some(plan.into_boxed_slice())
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
    if op == OP_LAUNCH {
        let Some(mut plan) = launch_plan(input) else {
            return ERR_UNSUPPORTED;
        };
        let buf = ApBuf {
            ptr: plan.as_mut_ptr(),
            len: plan.len(),
        };
        let _ = Box::into_raw(plan);
        unsafe { out.write(buf) };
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
        unsafe {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                buf.ptr, buf.len,
            )))
        };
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
    fn repeated_calls_return_the_same_bytes_without_allocating() {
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
        for (op, input, expected) in [
            (OP_ACP_ARGS, &[][..], b"acp".as_slice()),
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
            (
                OP_PROMPT_STEERING,
                &[input(b"Antigravity ACP Server"), input(b"false"), input(b"1"), input(b"5"), input(b"0"), input(b"false")],
                b"1".as_slice(),
            ),
            (OP_LOGIN, &[], b"agentpack-agy-login-\0Select login method\0\r\0url\x0012s\0-p\0/usage\0--output-format\0json".as_slice()),
        ] {
            let mut out = ApBuf {
                ptr: ptr::null_mut(),
                len: 0,
            };
            let mut call = || unsafe {
                libap_harness_agy_call(
                    handle,
                    black_box(op),
                    input.as_ptr(),
                    input.len(),
                    &mut out,
                    1,
                )
            };
            assert_eq!(call(), ERR_OK);
            let before = ap_mem::alloc_bytes();
            let status = call();
            let bytes = ap_mem::alloc_bytes() - before;
            assert_eq!(status, ERR_OK);
            assert_eq!(bytes, 0);
            assert_eq!(unsafe { slice::from_raw_parts(out.ptr, out.len) }, expected);
            unsafe { libap_harness_agy_free(out) };
        }
        libap_harness_agy_close(handle);
        assert_launch_uses_only_the_exact_output_allocation();
    }

    fn assert_launch_uses_only_the_exact_output_allocation() {
        let expected = b"plan\0true\x002s\0--dangerously-skip-permissions\0--add-dir\0/w\0acp\0--agent\0agentpack-code-mode";
        let args = [b"code-acp".as_slice(), b"yolo", b"/w"].map(|arg| ApBuf {
            ptr: arg.as_ptr().cast_mut(),
            len: arg.len(),
        });
        let mut out = ApBuf {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let before = ap_mem::alloc_bytes();
        let status = unsafe {
            libap_harness_agy_call(
                std::ptr::dangling_mut(),
                OP_LAUNCH,
                args.as_ptr(),
                args.len(),
                &mut out,
                1,
            )
        };
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(unsafe { input_bytes(&out) }, expected);
        assert_eq!(allocated, expected.len() as u64);
        unsafe { libap_harness_agy_free(out) };
    }
}
