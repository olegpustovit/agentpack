mod staging;
mod limits;

const OP_LIMITS: u32 = 20;

use std::ffi::c_void;
use std::{cell::RefCell, io::Write};

use ap_abi::output::{Output, publish, reclaim};

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

thread_local! {
    static PLAN: Output = const { Output::new() };
    static PLUGIN_INDICES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

const OP_TERMINAL_SESSION: u32 = 10;
const OP_ACP_BOOTSTRAP: u32 = 11;
const OP_FROZEN_COMPANIONS: u32 = 12;
const OP_STAGE_MCP: u32 = 13;
const OP_STAGE_HOOK_COMMAND: u32 = 14;
const OP_STAGE_GUIDANCE: u32 = 15;

const ACP_BOOTSTRAP: &str = concat!(
    "@agentclientprotocol/claude-agent-acp@0.100.0\0",
    "true\0true\0true\0",
    "CLAUDE_CODE_EXECUTABLE=\0",
    "CLAUDE_CODE_DISABLE_WORKFLOWS=1",
);

/// # Safety
/// `out` must be null or writable for one ABI record.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_claude_abi(out: *mut AbiInfo) -> i32 {
    if out.is_null() {
        return ERR_FAILED;
    }
    let mut info = ap_abi::info();
    info.abi_minor = 8;
    info.caps = (1 << (OP_TERMINAL_SESSION - 1))
        | (1 << (OP_ACP_BOOTSTRAP - 1))
        | (1 << (OP_FROZEN_COMPANIONS - 1))
        | (1 << (OP_STAGE_MCP - 1)) | (1 << (OP_STAGE_HOOK_COMMAND - 1))
        | (1 << (OP_STAGE_GUIDANCE - 1))
        | (1 << (OP_LIMITS - 1));
    unsafe { out.write(info) };
    ERR_OK
}

/// # Safety
/// `out` must be null or writable for one handle pointer.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_claude_open(out: *mut *mut c_void) -> i32 {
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
pub unsafe extern "C" fn libap_harness_claude_call(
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
    if op == 9 {
        return unsafe { plugin_plan(input, out) };
    }
    if op == OP_STAGE_MCP {
        let [keep, names, servers] = input else {
            return ERR_UNSUPPORTED;
        };
        let mut output = PLAN.with(Output::take);
        let [keep, names, servers] =
            [keep, names, servers].map(|field| unsafe { input_bytes(field) });
        if !staging::mcp_companions(&mut output, keep, names, servers) {
            PLAN.with(|plan| plan.recycle(output));
            return ERR_UNSUPPORTED;
        }
        return unsafe { write_plan(output, out) };
    }
    if matches!(op, OP_STAGE_HOOK_COMMAND | OP_STAGE_GUIDANCE) {
        let [executable, spec] = input else {
            return ERR_UNSUPPORTED;
        };
        let mut output = PLAN.with(Output::take);
        let [executable, spec] = [executable, spec].map(|field| unsafe { input_bytes(field) });
        if !staging::hook_command(&mut output, executable, spec, op == OP_STAGE_GUIDANCE) {
            PLAN.with(|plan| plan.recycle(output));
            return ERR_UNSUPPORTED;
        }
        return unsafe { write_plan(output, out) };
    }
    if op == OP_LIMITS {
        let Some(window) = limits::project(input) else { return ERR_UNSUPPORTED; };
        unsafe { out.write(window) };
        return ERR_OK;
    }
    let output: &[u8] = match (op, input) {
        (1, []) => b"--dangerously-skip-permissions\0--settings\0--plugin-dir",
        (2, [method]) if (unsafe { input_bytes(method) }) == b"console" => {
            b"auth\0login\0--console\0code"
        }
        (2, [_]) => b"auth\0login\0--claudeai\0code",
        (3, [method]) => match unsafe { input_bytes(method) } {
            b"session/new" | b"session/load" | b"session/resume" | b"session/fork" => b"configure",
            _ => b"unchanged",
        },
        (5, [method]) if (unsafe { input_bytes(method) }) == b"console" => {
            b"auth\0login\0--console\0code\0BROWSER=true"
        }
        (5, [_]) => b"auth\0login\0--claudeai\0code\0BROWSER=true",
        (6, [replace, code]) => match unsafe { (input_bytes(replace), input_bytes(code)) } {
            (b"true", b"true") => b"tools\0Agent\0Task\0Bash\0PowerShell\0Monitor\0Read\0Write\0Edit\0MultiEdit\0NotebookEdit\0Glob\0Grep",
            (b"true", b"false") => b"tools\0Agent\0Task",
            (b"false", b"true") => b"tools\0Bash\0PowerShell\0Monitor\0Read\0Write\0Edit\0MultiEdit\0NotebookEdit\0Glob\0Grep",
            (b"false", b"false") => b"tools",
            _ => return ERR_UNSUPPORTED,
        },
        (7, [replace]) => match unsafe { input_bytes(replace) } {
            b"true" => b"CLAUDE_CODE_EXECUTABLE=\0CLAUDE_CODE_DISABLE_WORKFLOWS=1",
            b"false" => b"CLAUDE_CODE_EXECUTABLE=",
            _ => return ERR_UNSUPPORTED,
        },
        (8, [action]) => match unsafe { input_bytes(action) } {
            b"status" => b"auth\0status\0--json",
            b"logout" => b"auth\0logout",
            _ => return ERR_UNSUPPORTED,
        },
        (OP_TERMINAL_SESSION, []) => concat!(
            "--resume\0",
            "5\0",
            "UserPromptSubmit\0\0working\0",
            "PostToolUse\0*\0working\0",
            "Notification\0permission_prompt\0needs_you\0",
            "Stop\0\0idle",
        )
        .as_bytes(),
        (OP_FROZEN_COMPANIONS, [keep]) => match staging::empty_companions(unsafe { input_bytes(keep) }) {
            Some(companions) => companions,
            None => return ERR_UNSUPPORTED,
        },
        (OP_ACP_BOOTSTRAP, [replace]) => match unsafe { input_bytes(replace) } {
            b"true" => ACP_BOOTSTRAP.as_bytes(),
            b"false" => ACP_BOOTSTRAP.rsplit_once('\0').unwrap().0.as_bytes(),
            _ => return ERR_UNSUPPORTED,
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

const MAX_PLAN: usize = 1 << 20;

unsafe fn terminal_plan(input: &[ApBuf], out: *mut ApBuf) -> i32 {
    let [yolo, count, args @ ..] = input else {
        return ERR_UNSUPPORTED;
    };
    let yolo = match unsafe { input_bytes(yolo) } {
        b"true" => true,
        b"false" => false,
        _ => return ERR_UNSUPPORTED,
    };
    let Ok(count) = std::str::from_utf8(unsafe { input_bytes(count) })
        .unwrap_or("")
        .parse::<usize>()
    else {
        return ERR_UNSUPPORTED;
    };
    let Some((plugins, argv)) = args.split_at_checked(count) else {
        return ERR_UNSUPPORTED;
    };
    const HEADER: &[u8] = b"plan\0--settings\0";
    const PLUGIN: &[u8] = b"\0--plugin-dir\0";
    const YOLO: &[u8] = b"--dangerously-skip-permissions";
    let Some(size) = args
        .iter()
        .try_fold(HEADER.len() + YOLO.len() + 1, |total, arg| {
            total.checked_add(arg.len)?.checked_add(1)
        })
        .and_then(|total| total.checked_add(plugins.len().checked_mul(PLUGIN.len() - 1)?))
    else {
        return ERR_UNSUPPORTED;
    };
    if size > MAX_PLAN
        || args
            .iter()
            .any(|arg| unsafe { input_bytes(arg) }.contains(&0))
    {
        return ERR_UNSUPPORTED;
    }
    let mut output = PLAN.with(Output::take);
    output.reserve(size + size_of::<usize>());
    output.extend_from_slice(HEADER);
    for arg in plugins {
        output.extend_from_slice(PLUGIN);
        output.extend_from_slice(unsafe { input_bytes(arg) });
    }
    if yolo && !argv.iter().any(|arg| (unsafe { input_bytes(arg) }) == YOLO) {
        output.push(0);
        output.extend_from_slice(YOLO);
    }
    for arg in argv {
        output.push(0);
        output.extend_from_slice(unsafe { input_bytes(arg) });
    }
    unsafe { write_plan(output, out) }
}

unsafe fn plugin_plan(input: &[ApBuf], out: *mut ApBuf) -> i32 {
    let [existing, paths @ ..] = input else {
        return ERR_UNSUPPORTED;
    };
    let Ok(existing) = std::str::from_utf8(unsafe { input_bytes(existing) })
        .unwrap_or("")
        .parse::<usize>()
    else {
        return ERR_UNSUPPORTED;
    };
    if existing > paths.len()
        || paths
            .iter()
            .try_fold(paths.len(), |size, path| size.checked_add(path.len))
            .unwrap_or(usize::MAX)
            > MAX_PLAN
    {
        return ERR_UNSUPPORTED;
    }
    let mut output = PLAN.with(Output::take);
    output.extend_from_slice(b"plan\0plugins");
    let write = PLUGIN_INDICES.with_borrow_mut(|indices| {
        indices.clear();
        indices.extend(
            paths
                .iter()
                .enumerate()
                .filter_map(|(index, path)| (index >= existing || path.len != 0).then_some(index)),
        );
        let path = |index: usize| unsafe { input_bytes(&paths[index]) };
        indices.sort_unstable_by(|a, b| path(*a).cmp(path(*b)).then(a.cmp(b)));
        indices.dedup_by(|a, b| path(*a) == path(*b));
        indices.sort_unstable();
        indices
            .iter()
            .all(|index| write!(output, "\0{index}").is_ok() && output.len() <= MAX_PLAN)
    });
    if !write {
        PLAN.with(|plan| plan.recycle(output));
        return ERR_UNSUPPORTED;
    }
    unsafe { write_plan(output, out) }
}

unsafe fn write_plan(output: Vec<u8>, out: *mut ApBuf) -> i32 {
    unsafe { out.write(publish(output)) };
    ERR_OK
}

/// # Safety
/// buf must be an unmodified output from this library. Only tagged plans are owned.
#[no_mangle]
pub unsafe extern "C" fn libap_harness_claude_free(buf: ApBuf) {
    if !buf.ptr.is_null()
        && buf.len >= 5
        && (unsafe { std::slice::from_raw_parts(buf.ptr, 5) } == b"plan\0"
            || unsafe { std::slice::from_raw_parts(buf.ptr, 4) } == b"mcp\0")
    {
        let output = unsafe { reclaim(buf) };
        PLAN.with(|plan| plan.recycle(output));
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_claude_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_claude_alloc_count() -> u64 {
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
    assert_eq!(unsafe { libap_harness_claude_abi(&mut abi) }, ERR_OK);
    let mut handle = std::ptr::null_mut();
    assert_eq!(unsafe { libap_harness_claude_open(&mut handle) }, ERR_OK);
    let mut covered = 0;
    let limits = limits::FIXTURE.map(input);
    for (op, args) in [
        (OP_LIMITS, &limits[..]),
        (1, &[][..]),
        (2, &[input(b"console")]),
        (3, &[input(b"session/fork")]),
        (4, &[input(b"true"), input(b"0"), input(b"--"), input(b"")]),
        (5, &[input(b"console")]),
        (6, &[input(b"true"), input(b"true")]),
        (7, &[input(b"true")]),
        (8, &[input(b"status")]),
        (
            9,
            &[
                input(b"2"),
                input(b"a"),
                input(b""),
                input(b"a"),
                input(b"b"),
            ],
        ),
        (OP_TERMINAL_SESSION, &[]),
        (OP_ACP_BOOTSTRAP, &[input(b"true")]),
        (OP_ACP_BOOTSTRAP, &[input(b"false")]),
        (OP_FROZEN_COMPANIONS, &[input(b"true")]),
        (OP_FROZEN_COMPANIONS, &[input(b"false")]),
        (OP_STAGE_HOOK_COMMAND, &[input(b"/fixture/ap"), input(b"/fixture/hook's spec.json")]),
        (OP_STAGE_GUIDANCE, &[input(b"/fixture/ap"), input(b"/fixture/project guidance.md")]),
        (
            OP_STAGE_MCP,
            &[
                input(b"false"),
                input(b"[\n  \"fixture\"\n]"),
                input(b"{\n  \"fixture\": {\"command\": \"true\"}\n}"),
            ],
        ),
    ] {
        let call = || {
            let mut out = input(b"");
            let status = unsafe {
                libap_harness_claude_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
            };
            if status == ERR_OK {
                unsafe { libap_harness_claude_free(out) };
            }
            status
        };
        assert_eq!(call(), ERR_OK, "warm-up op {op}");
        let before = (libap_harness_claude_alloc_count(), ap_mem::alloc_bytes());
        let status = std::hint::black_box(call());
        let after = (libap_harness_claude_alloc_count(), ap_mem::alloc_bytes());
        assert_eq!(status, ERR_OK, "op {op}");
        assert_eq!(after, before, "op {op} allocated");
        covered |= 1 << (op - 1);
    }
    assert_eq!(
        abi.caps & !covered,
        0,
        "missing fixtures for capability bits"
    );
    let mut out = input(b"");
    for (op, args, expected) in [
        (
            OP_STAGE_HOOK_COMMAND,
            &[input(b"/fixture/ap"), input(b"/fixture/hook's spec.json")][..],
            &b"plan\0/fixture/ap hook-exec command --target claude --spec '/fixture/hook'\\''s spec.json'"[..],
        ),
        (
            4,
            &[input(b"true"), input(b"0"), input(b"--"), input(b"")][..],
            &b"plan\0--settings\0\0--dangerously-skip-permissions\0--\0"[..],
        ),
        (
            9,
            &[
                input(b"2"),
                input(b"a"),
                input(b""),
                input(b"a"),
                input(b"b"),
            ][..],
            &b"plan\0plugins\00\03"[..],
        ),
    ] {
        for _ in 0..10 {
            assert_eq!(
                unsafe {
                    libap_harness_claude_call(handle, op, args.as_ptr(), args.len(), &mut out, 1)
                },
                ERR_OK
            );
            assert_eq!(unsafe { input_bytes(&out) }, expected);
            unsafe { libap_harness_claude_free(out) };
            out = input(b"");
        }
    }
    libap_harness_claude_close(handle);
}
