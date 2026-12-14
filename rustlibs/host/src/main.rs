use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [directory] = args.as_slice() else {
        eprintln!("usage: ap-host <dylib-directory>");
        return ExitCode::FAILURE;
    };
    let directory = match std::path::absolute(directory) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("ap-host: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut status = ExitCode::SUCCESS;
    for name in [
        "libap_pm",
        "libap_db",
        "libap_secrets",
        "libap_harness_agy",
        "libap_codemode",
    ] {
        let path = directory.join(format!("{name}{}", std::env::consts::DLL_SUFFIX));
        match unix::abi_major(&path, name) {
            Ok(major) => println!("{name} abi_major={major}"),
            Err(error) => {
                println!("{name} abi_major=- error={error:?}");
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("ap-host: unsupported platform");
    ExitCode::FAILURE
}

#[cfg(unix)]
mod unix {
    use std::ffi::{c_char, c_int, c_void, CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const RTLD_NOW: c_int = 2;

    #[cfg_attr(any(target_os = "linux", target_os = "android"), link(name = "dl"))]
    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlerror() -> *const c_char;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    // Matches ap_abi_info in rustlibs/ap_abi.h.
    #[repr(C)]
    #[derive(Default)]
    struct AbiInfo {
        size: u32,
        abi_major: u16,
        abi_minor: u16,
        caps: u64,
    }

    pub fn abi_major(path: &Path, name: &str) -> Result<u16, String> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
        let symbol = CString::new(format!("{}_abi", name.trim_start_matches("lib"))).unwrap();
        let stub_symbol = CString::new(format!("{name}_abi")).unwrap();

        // The probe loads native libraries supplied by the caller and uses their C ABI.
        unsafe {
            let handle = dlopen(path.as_ptr(), RTLD_NOW);
            if handle.is_null() {
                let error = dlerror();
                return Err(if error.is_null() {
                    "dlopen failed".into()
                } else {
                    CStr::from_ptr(error).to_string_lossy().into_owned()
                });
            }

            let mut address = dlsym(handle, symbol.as_ptr());
            if address.is_null() {
                // The initial stubs export the filename prefix, including "lib".
                address = dlsym(handle, stub_symbol.as_ptr());
            }
            let result = if address.is_null() {
                Err(format!("missing ABI symbol {symbol:?} or {stub_symbol:?}"))
            } else {
                let abi: unsafe extern "C" fn(*mut AbiInfo) -> c_int = std::mem::transmute(address);
                let mut info = AbiInfo::default();
                match abi(&mut info) {
                    0 => Ok(info.abi_major),
                    status => Err(format!("ABI call returned {status}")),
                }
            };
            dlclose(handle);
            result
        }
    }
}
