use std::ffi::c_void;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

#[no_mangle]
pub extern "C" fn libap_codemode_abi(out: *mut ap_abi::AbiInfo) -> i32 {
    if out.is_null() {
        return ap_abi::ERR_FAILED;
    }
    unsafe { *out = ap_abi::info(); }
    ap_abi::ERR_OK
}

#[no_mangle]
pub extern "C" fn libap_codemode_open(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return ap_abi::ERR_FAILED;
    }
    unsafe { *out = 1 as *mut c_void; }
    ap_abi::ERR_OK
}

#[no_mangle]
pub extern "C" fn libap_codemode_call(
    _h: *mut c_void,
    _op: u32,
    _inn: *const ap_abi::ApBuf,
    _nin: usize,
    _out: *mut ap_abi::ApBuf,
    _nout: usize,
) -> i32 {
    ap_abi::ERR_UNSUPPORTED
}

#[no_mangle]
pub extern "C" fn libap_codemode_free(buf: ap_abi::ApBuf) {
    if buf.ptr.is_null() || buf.len == 0 {
        return;
    }
    unsafe {
        let _ = Vec::from_raw_parts(buf.ptr, buf.len, buf.len);
    }
}

#[no_mangle]
pub extern "C" fn libap_codemode_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_codemode_alloc_count() -> u64 {
    ap_mem::alloc_count()
}

#[test]
fn unsupported_guest_keeps_wazero_fallback_allocation_free() {
    use std::ptr::{null, null_mut};

    let mut info = ap_abi::info();
    assert_eq!(libap_codemode_abi(&mut info), ap_abi::ERR_OK);
    assert_eq!(info.caps, 0);
    let mut handle = null_mut();
    assert_eq!(libap_codemode_open(&mut handle), ap_abi::ERR_OK);
    let call = || libap_codemode_call(handle, 1, null(), 0, null_mut(), 0);
    assert_eq!(call(), ap_abi::ERR_UNSUPPORTED);
    let before = ap_mem::alloc_bytes();
    assert_eq!(call(), ap_abi::ERR_UNSUPPORTED);
    assert_eq!(ap_mem::alloc_bytes(), before);
    libap_codemode_close(handle);
}
