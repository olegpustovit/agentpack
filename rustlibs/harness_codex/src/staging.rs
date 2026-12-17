use ap_abi::{
    output::{publish, reclaim, Output},
    ApBuf, ERR_OK, ERR_UNSUPPORTED,
};

pub(super) const TAG: &[u8] = b"config\0";
thread_local! {
    static CONFIG: Output = const { Output::new() };
}

pub(super) unsafe fn render(native_home: &[u8], out: *mut ApBuf) -> i32 {
    if native_home.len() > 4096 || std::str::from_utf8(native_home).is_err() {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = CONFIG.with(Output::take);
    buffer.extend_from_slice(TAG);
    buffer.extend_from_slice(b"cli_auth_credentials_store = 'file'\nmcp_oauth_credentials_store = 'file'\nsqlite_home = ");
    super::agents::quoted(&mut buffer, native_home);
    buffer.push(b'\n');
    unsafe { out.write(publish(buffer)) };
    ERR_OK
}

pub(super) unsafe fn free(buf: ApBuf) {
    let bytes = unsafe { reclaim(buf) };
    let _ = CONFIG.try_with(|slot| slot.recycle(bytes));
}
