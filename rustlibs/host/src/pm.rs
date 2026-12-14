use crate::{libraries, platform::Library};
use ap_abi::{ApBuf, ERR_OK, OP_PM_CACHE_VERIFY, OP_PM_DIGEST};
use std::ffi::{c_void, CStr, OsStr};
use std::path::Path;
use std::ptr;

const DIGEST_PREFIX: &str = "sha256-tree-v2:";
const DIGEST_LENGTH: usize = DIGEST_PREFIX.len() + 64;
const ERR_CACHE_MISMATCH: i32 = 3;

type Open = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type Call = unsafe extern "C" fn(*mut c_void, u32, *const ApBuf, usize, *mut ApBuf, usize) -> i32;
type Free = unsafe extern "C" fn(ApBuf);
type Close = unsafe extern "C" fn(*mut c_void);

pub(crate) fn run(path: &Path, expected: Option<&OsStr>) -> Result<(), String> {
    let expected = expected
        .map(|value| {
            value
                .to_str()
                .filter(|value| valid_digest(value))
                .ok_or("expected sha256-tree-v2: followed by 64 lowercase hexadecimal digits")
        })
        .transpose()?;
    let info = path
        .symlink_metadata()
        .map_err(|error| format!("inspect package tree {}: {error}", path.display()))?;
    if !info.is_dir() {
        return Err(format!(
            "package tree {} is not a directory",
            path.display()
        ));
    }
    let pm = Pm::open(libraries::load_pm()?)?;
    let path_bytes = path.as_os_str().as_encoded_bytes();
    #[cfg(windows)]
    if path.to_str().is_none() {
        return Err("PM requires a Unicode Windows path".into());
    }
    let result = if let Some(expected) = expected {
        let input = [input(path_bytes), input(expected.as_bytes())];
        let status = unsafe {
            (pm.call)(
                pm.handle,
                OP_PM_CACHE_VERIFY,
                input.as_ptr(),
                input.len(),
                ptr::null_mut(),
                0,
            )
        };
        match status {
            ERR_OK => Ok(expected.to_owned()),
            ERR_CACHE_MISMATCH => {
                let actual = pm.digest(path_bytes)?;
                if actual == expected {
                    return Err(format!(
                        "package tree {} changed during verification",
                        path.display()
                    ));
                }
                Err(format!(
                    "package tree {}: expected {expected}, got {actual}",
                    path.display()
                ))
            }
            _ => Err(format!(
                "verify package tree {}: native PM status {status}",
                path.display()
            )),
        }
    } else {
        pm.digest(path_bytes)
            .map_err(|error| format!("hash package tree {}: {error}", path.display()))
    }?;
    println!("{result}");
    Ok(())
}

fn valid_digest(value: &str) -> bool {
    value.strip_prefix(DIGEST_PREFIX).is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn input(bytes: &[u8]) -> ApBuf {
    ApBuf {
        ptr: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
    }
}

struct Pm {
    _library: Library,
    handle: *mut c_void,
    call: Call,
    free: Free,
    close: Close,
}

impl Pm {
    fn open(library: Library) -> Result<Self, String> {
        let load = |name: &CStr| {
            let address = library.symbol(name);
            if address.is_null() {
                Err(format!("missing {}", name.to_string_lossy()))
            } else {
                Ok(address)
            }
        };
        // The verified PM ABI defines these four signatures in ap_abi.h.
        let open = unsafe { std::mem::transmute::<_, Open>(load(c"ap_pm_open")?) };
        let call = unsafe { std::mem::transmute::<_, Call>(load(c"ap_pm_call")?) };
        let free = unsafe { std::mem::transmute::<_, Free>(load(c"ap_pm_free")?) };
        let close = unsafe { std::mem::transmute::<_, Close>(load(c"ap_pm_close")?) };
        let mut handle = ptr::null_mut();
        let status = unsafe { open(&mut handle) };
        if status != ERR_OK || handle.is_null() {
            if !handle.is_null() {
                unsafe { close(handle) };
            }
            return Err(format!("open native PM: status {status}"));
        }
        Ok(Self {
            _library: library,
            handle,
            call,
            free,
            close,
        })
    }

    fn digest(&self, path: &[u8]) -> Result<String, String> {
        let mut output = ApBuf {
            ptr: ptr::null_mut(),
            len: 0,
        };
        let status =
            unsafe { (self.call)(self.handle, OP_PM_DIGEST, &input(path), 1, &mut output, 1) };
        let result = if status != ERR_OK {
            Err(format!("native PM status {status}"))
        } else if output.ptr.is_null() || output.len != DIGEST_LENGTH {
            Err("native PM returned an invalid digest".into())
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(output.ptr, output.len) };
            std::str::from_utf8(bytes)
                .ok()
                .filter(|value| valid_digest(value))
                .map(ToOwned::to_owned)
                .ok_or_else(|| "native PM returned an invalid digest".into())
        };
        if !output.ptr.is_null() {
            unsafe { (self.free)(output) };
        }
        result
    }
}

impl Drop for Pm {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle) };
    }
}
