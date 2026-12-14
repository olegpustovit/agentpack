use std::ffi::c_void;

#[global_allocator]
static ALLOC: ap_mem::Count = ap_mem::Count;

#[no_mangle]
pub extern "C" fn libap_harness_agy_abi(out: *mut ap_abi::AbiInfo) -> i32 {
    if out.is_null() {
        return ap_abi::ERR_FAILED;
    }
    unsafe { *out = ap_abi::info(); }
    ap_abi::ERR_OK
}

#[no_mangle]
pub extern "C" fn libap_harness_agy_open(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return ap_abi::ERR_FAILED;
    }
    unsafe { *out = 1 as *mut c_void; }
    ap_abi::ERR_OK
}

#[no_mangle]
pub extern "C" fn libap_harness_agy_call(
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
pub extern "C" fn libap_harness_agy_free(buf: ap_abi::ApBuf) {
    if buf.ptr.is_null() || buf.len == 0 {
        return;
    }
    unsafe {
        let _ = Vec::from_raw_parts(buf.ptr, buf.len, buf.len);
    }
}

#[no_mangle]
pub extern "C" fn libap_harness_agy_close(_h: *mut c_void) {}

#[no_mangle]
pub extern "C" fn libap_harness_agy_alloc_count() -> u64 {
    ap_mem::alloc_count()
}
