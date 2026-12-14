use std::ffi::c_void;

use ap_abi::{AbiInfo, ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

const OP_ACP_ARGS: u32 = 1;
const OP_CODE_MODE_ACP_ARGS: u32 = 2;
const OP_ACCOUNT_PROBE_ARGS: u32 = 6;
const OP_ACCOUNT_PROBE_STATUS: u32 = 7;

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
    unsafe { out.write(ap_abi::info()) };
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
    let args: &[u8] = match op {
        OP_ACP_ARGS => acp_arguments(false),
        OP_CODE_MODE_ACP_ARGS => acp_arguments(true),
        3 => b"agentpack-agy-login-\0Select login method\0\r\0url",
        4 if !input.is_empty() => {
            let (mode, argv) = input.split_first().unwrap();
            let workspace = !argv.iter().enumerate().any(|(i, arg)| {
                let arg = unsafe { input_bytes(arg) };
                arg.starts_with(b"--add-dir=") || (arg == b"--add-dir" && i + 1 < argv.len())
            });
            let skip = (unsafe { input_bytes(mode) }) == b"yolo"
                && !argv
                    .iter()
                    .any(|arg| (unsafe { input_bytes(arg) }) == b"--dangerously-skip-permissions");
            match (workspace, skip) {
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

// Argument bytes are static and remain valid for the lifetime of the library.
#[no_mangle]
pub extern "C" fn libap_harness_agy_free(_buf: ApBuf) {}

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
            libap_harness_agy_free(out);
        }
        libap_harness_agy_close(handle);
    }
}
