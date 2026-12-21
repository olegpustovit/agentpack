use app_core::auth::TokenStorage;
use std::ffi::{c_char, c_void, CStr, CString};
use std::{io, ptr};

unsafe extern "C" {
    fn ap_keychain_save(account: *const c_char, secret: *const c_char) -> i32;
    fn ap_keychain_load(account: *const c_char, secret: *mut *mut c_char) -> i32;
    fn free(pointer: *mut c_void);
}

pub const STORAGE: TokenStorage = TokenStorage { save, load };

fn argument(text: &str) -> io::Result<CString> {
    CString::new(text).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn checked(status: i32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("Keychain status {status}")))
    }
}

fn save(account: &str, secret: Option<&str>) -> io::Result<()> {
    let account = argument(account)?;
    let secret = secret.map(argument).transpose()?;
    // The native call consumes the borrowed NUL-terminated arguments synchronously.
    checked(unsafe {
        ap_keychain_save(
            account.as_ptr(),
            secret.as_ref().map_or(ptr::null(), |text| text.as_ptr()),
        )
    })
}

fn load(account: &str) -> io::Result<Option<String>> {
    let account = argument(account)?;
    let mut secret = ptr::null_mut();
    // On success the shim either leaves secret null or returns a malloc-owned C string.
    checked(unsafe { ap_keychain_load(account.as_ptr(), &mut secret) })?;
    if secret.is_null() {
        return Ok(None);
    }
    let result = unsafe { CStr::from_ptr(secret) }
        .to_str()
        .map(str::to_owned);
    unsafe { free(secret.cast()) };
    result
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
#[test]
fn auth_keychain_rejects_nul_before_ffi() {
    assert_eq!(
        load("bad\0account").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        save("fixture", Some("bad\0secret")).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}
