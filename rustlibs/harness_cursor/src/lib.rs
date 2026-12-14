use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_LAUNCH: u32 = 6;
const OP_LOGIN: u32 = 7;
const OP_RUN_ERROR: u32 = 8;
const OP_REFUSE: u32 = 9;
const PLAN_TAG: &[u8] = b"plan\0";
const PLAN_LIMIT: usize = 1 << 20;

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 2;
    info.caps = 0b1111;
    unsafe { out.write(info) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_open(out: *mut *mut c_void) -> i32 {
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

fn launch_plan(input: &[ApBuf]) -> Option<Box<[u8]>> {
    let [kind, workspace, yolo, argv @ ..] = input else {
        return None;
    };
    let yolo = match unsafe { input_bytes(yolo) } {
        b"true" => true,
        b"false" => false,
        _ => return None,
    };
    let acp = match (unsafe { input_bytes(kind) }, argv) {
        (b"terminal", _) => None,
        (b"acp", []) => Some(b"acp".as_slice()),
        _ => return None,
    };
    let trailing = || {
        argv.iter()
            .map(|arg| unsafe { input_bytes(arg) })
            .chain(acp)
    };
    let mut list = trailing().peekable();
    let mut has_workspace = false;
    while let Some(arg) = list.next() {
        if arg.starts_with(b"--workspace=") || (arg == b"--workspace" && list.peek().is_some()) {
            has_workspace = true;
            break;
        }
    }
    let workspace =
        (!has_workspace).then(|| [b"--workspace".as_slice(), unsafe { input_bytes(workspace) }]);
    let with_workspace = || workspace.into_iter().flatten().chain(trailing());
    let force = (yolo && !with_workspace().any(|arg| matches!(arg, b"--force" | b"--yolo")))
        .then_some(b"--force".as_slice());
    let before_trust = || force.into_iter().chain(with_workspace());
    let mut list = before_trust().peekable();
    let mut allows_trust = false;
    while let Some(arg) = list.next() {
        if matches!(arg, b"-p" | b"--print")
            || arg.starts_with(b"--output-format=")
            || (arg == b"--output-format" && list.peek().is_some())
        {
            allows_trust = true;
            break;
        }
    }
    let trust = (allows_trust && !before_trust().any(|arg| arg == b"--trust"))
        .then_some(b"--trust".as_slice());
    let args = || trust.into_iter().chain(before_trust());
    let len = args().try_fold(PLAN_TAG.len() - 1, |len, arg| {
        let len = len.checked_add(1)?.checked_add(arg.len())?;
        (len <= PLAN_LIMIT && !arg.contains(&0)).then_some(len)
    })?;
    let mut plan = Vec::with_capacity(len);
    plan.extend_from_slice(b"plan");
    for arg in args() {
        plan.push(0);
        plan.extend_from_slice(arg);
    }
    Some(plan.into_boxed_slice())
}

fn run_failed(line: &[u8]) -> bool {
    let Some(rest) = line.strip_prefix(b"Error: ") else {
        return false;
    };
    let Some(colon) = rest.iter().position(|byte| *byte == b':') else {
        return false;
    };
    rest[colon..].starts_with(b": ")
        && rest[..colon].strip_suffix(b"Error").is_some_and(|name| {
            !name.is_empty()
                && name
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        })
}

/// # Safety
/// Input descriptors and nonempty buffers must be readable, and out writable.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_call(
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
    let output: &[u8] = match (op, input) {
        (1, []) => b"--workspace\0--force\0--yolo\0--trust",
        (2, []) => b"login\0NO_OPEN_BROWSER=1",
        (3, []) => b"acp",
        (4, [kind]) => classify(unsafe { input_bytes(kind) }),
        (5, [method, request]) => match (unsafe { input_bytes(method) }, unsafe {
            input_bytes(request)
        }) {
            (b"cursor/ask_question", b"true") => b"ask_question\0_agentpack/cursor/ask_question",
            (b"cursor/create_plan", b"true") => b"create_plan\0_agentpack/cursor/create_plan",
            (method, b"true" | b"false") => match method.strip_prefix(b"cursor/") {
                Some(b"ask_question") => b"ask_question",
                Some(b"create_plan") => b"create_plan",
                Some(b"update_todos") => b"update_todos",
                Some(b"task") => b"task",
                Some(b"generate_image") => b"generate_image",
                Some(_) => b"drop",
                None => return ERR_UNSUPPORTED,
            },
            _ => return ERR_UNSUPPORTED,
        },
        (OP_LOGIN, [kind, file_store]) => match (unsafe { input_bytes(kind) }, unsafe {
            input_bytes(file_store)
        }) {
            (b"login", b"true") => b"login\0NO_OPEN_BROWSER=1\0AGENT_CLI_CREDENTIAL_STORE=file",
            (b"login", b"false") => b"login\0NO_OPEN_BROWSER=1",
            (b"logout", b"true") => b"logout\0AGENT_CLI_CREDENTIAL_STORE=file",
            (b"logout", b"false") => b"logout",
            _ => return ERR_UNSUPPORTED,
        },
        (OP_RUN_ERROR, [text]) => {
            if run_failed(unsafe { input_bytes(text) }) {
                b"1"
            } else {
                b"0"
            }
        }
        (OP_REFUSE, [kind]) => {
            if matches!(
                unsafe { input_bytes(kind) },
                b"execute" | b"edit" | b"delete" | b"move"
            ) {
                b"1"
            } else {
                b"0"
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

/// # Safety
/// buf must be an unmodified output from this library. Only tagged launch plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_cursor_free(buf: ApBuf) {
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
pub extern "C" fn libap_harness_cursor_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_cursor_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

fn classify(kind: &[u8]) -> &'static [u8] {
    match kind {
        b"ask_question" | b"create_plan" => b"request",
        b"update_todos" | b"task" | b"generate_image" => b"notice",
        _ => b"drop",
    }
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
        (4, &[input(b"ask_question")]),
        (5, &[input(b"cursor/ask_question"), input(b"true")]),
        (OP_LOGIN, &[input(b"login"), input(b"true")]),
        (
            OP_RUN_ERROR,
            &[input(b"Error: RetriableError: unavailable")],
        ),
        (OP_REFUSE, &[input(b"execute")]),
    ] {
        let mut call = || unsafe {
            libap_harness_cursor_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
        };
        assert_eq!(call(), ERR_OK);
        let before = ap_mem::alloc_bytes();
        let status = std::hint::black_box(call());
        let allocated = ap_mem::alloc_bytes() - before;
        assert_eq!(status, ERR_OK);
        assert_eq!(allocated, 0);
    }
    let args = [b"terminal".as_slice(), b"/workspace", b"true", b"--print"].map(input);
    let expected = b"plan\0--trust\0--force\0--workspace\0/workspace\0--print";
    let before = ap_mem::alloc_bytes();
    let status = unsafe {
        libap_harness_cursor_call(handle, OP_LAUNCH, args.as_ptr(), args.len(), &mut out, 1)
    };
    let allocated = ap_mem::alloc_bytes() - before;
    assert_eq!(status, ERR_OK);
    assert_eq!(unsafe { input_bytes(&out) }, expected);
    assert_eq!(allocated, expected.len() as u64);
    unsafe { libap_harness_cursor_free(out) };
}
