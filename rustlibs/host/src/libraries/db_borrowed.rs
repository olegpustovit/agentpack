use super::{Call, Handle, Library};
use ap_abi::{ApBuf, ERR_FAILED, ERR_OK, ERR_UNSUPPORTED};

const CAP_BORROWED: u64 = 1 << 29;

pub(super) fn load(
    library: &Library,
    name: &str,
    prefix: &str,
    caps: u64,
) -> Result<Option<Call>, String> {
    if name != "libap_db" || caps & CAP_BORROWED == 0 {
        return Ok(None);
    }
    if prefix != "ap_db" {
        return Err("borrowed DB ABI requires the ap_db prefix".into());
    }
    let address = library.symbol(c"ap_db_call_borrowed");
    if address.is_null() {
        return Err("missing ap_db_call_borrowed".into());
    }
    Ok(Some(unsafe { std::mem::transmute::<_, Call>(address) }))
}

impl Handle {
    pub fn supports_borrowed(&self) -> bool {
        self.db_borrowed.is_some()
    }

    /// The DB handle owns the returned bytes until its next call or close.
    pub fn invoke_borrowed<const N: usize>(
        &mut self,
        op: u32,
        input: &[u8],
        max: usize,
    ) -> Result<(i32, [&[u8]; N]), String> {
        let call = self.db_borrowed.ok_or("borrowed DB ABI is unavailable")?;
        let input = ApBuf {
            ptr: input.as_ptr().cast_mut(),
            len: input.len(),
        };
        let mut buffers = [const {
            ApBuf {
                ptr: std::ptr::null_mut(),
                len: 0,
            }
        }; N];
        let status = unsafe { call(self.raw, op, &input, 1, buffers.as_mut_ptr(), N) };
        if !matches!(status, ERR_OK | ERR_UNSUPPORTED | ERR_FAILED) {
            return Err(format!(
                "DB operation {op} returned invalid status {status}"
            ));
        }
        let mut output = [&[][..]; N];
        for (buffer, bytes) in buffers.into_iter().zip(&mut output) {
            if buffer.len == 0 {
                continue;
            }
            if buffer.ptr.is_null()
                || buffer.len > max.min(isize::MAX as usize)
                || buffer.ptr.addr().checked_add(buffer.len).is_none()
            {
                return Err(format!(
                    "DB operation {op} returned an invalid borrowed buffer"
                ));
            }
            *bytes = unsafe { std::slice::from_raw_parts(buffer.ptr, buffer.len) };
        }
        Ok((status, output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    fn fixture(root: &std::path::Path, variant: &str) -> PathBuf {
        let source = root.join("db.rs");
        fs::write(
            &source,
            r#"
use std::ffi::c_void;
#[repr(C)]
pub struct Abi { size: u32, major: u16, minor: u16, caps: u64 }
#[repr(C)]
pub struct Buf { ptr: *mut u8, len: usize }
#[no_mangle]
pub extern "C" fn ap_db_abi(info: &mut Abi) -> i32 {
    *info = Abi { size: 16, major: 1, minor: 19, caps: if cfg!(legacy) { 0 } else { 1 << 29 } };
    0
}
#[no_mangle]
pub extern "C" fn ap_db_open(handle: &mut *mut c_void) -> i32 {
    *handle = Box::into_raw(Box::new(0u8)).cast();
    0
}
#[no_mangle] pub extern "C" fn ap_db_call() {}
#[no_mangle] pub extern "C" fn ap_db_free(_: Buf) { std::process::abort() }
#[no_mangle]
pub unsafe extern "C" fn ap_db_close(handle: *mut c_void) {
    drop(Box::from_raw(handle.cast::<u8>()));
}
#[cfg(valid)]
#[no_mangle]
pub unsafe extern "C" fn ap_db_call_borrowed(
    handle: *mut c_void, op: u32, input: *const Buf, nin: usize, output: *mut Buf, nout: usize,
) -> i32 {
    if nin != 1 || nout != 2 || (*input).len != 1 {
        return 2;
    }
    let ptr = handle.cast::<u8>();
    *ptr = *(*input).ptr;
    *output = Buf { ptr: if op == 1 { std::ptr::null_mut() } else { ptr }, len: 1 };
    if op == 2 { 99 } else { 0 }
}
"#,
        )
        .unwrap();
        let library = root.join(format!("{variant}{}", std::env::consts::DLL_SUFFIX));
        let status = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args([
                "--edition=2021",
                "--crate-type=cdylib",
                "--cfg",
                variant,
                "-o",
            ])
            .arg(&library)
            .arg(source)
            .status()
            .unwrap();
        assert!(status.success());
        library
    }

    #[test]
    fn borrowed_db_checks_capability_and_result() {
        let root = tempfile::tempdir().unwrap();
        let load =
            |variant| super::super::open_verified(&fixture(root.path(), variant), "libap_db");
        let mut old = load("legacy").unwrap().allocate().unwrap();
        assert!(!old.supports_borrowed());
        assert!(old.invoke_borrowed::<2>(0, b"a", 1).is_err());
        assert_eq!(
            load("missing").err().unwrap(),
            "missing ap_db_call_borrowed"
        );
        let mut db = load("valid").unwrap().allocate().unwrap();
        assert!(db.supports_borrowed());
        assert_eq!(
            db.invoke_borrowed(0, b"a", 1).unwrap(),
            (ERR_OK, [&b"a"[..], &[]])
        );
        assert_eq!(
            db.invoke_borrowed(0, b"b", 1).unwrap(),
            (ERR_OK, [&b"b"[..], &[]])
        );
        assert!(
            db.invoke_borrowed::<2>(0, b"a", 0)
                .unwrap_err()
                .contains("buffer")
        );
        assert!(
            db.invoke_borrowed::<2>(1, b"a", 1)
                .unwrap_err()
                .contains("buffer")
        );
        assert!(
            db.invoke_borrowed::<2>(2, b"a", 1)
                .unwrap_err()
                .contains("status 99")
        );
    }
}
