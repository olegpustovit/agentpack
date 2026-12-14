use std::process::ExitCode;

#[cfg(any(unix, windows))]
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
        #[cfg(windows)]
        let path = if path.exists() {
            path
        } else {
            directory.join(format!("{}.dll", name.trim_start_matches("lib")))
        };
        match abi_major(&path, name) {
            Ok(major) => println!("{name} abi_major={major}"),
            Err(error) => {
                println!("{name} abi_major=- error={error:?}");
                status = ExitCode::FAILURE;
            }
        }
    }
    status
}

#[cfg(not(any(unix, windows)))]
fn main() -> ExitCode {
    eprintln!("ap-host: unsupported platform");
    ExitCode::FAILURE
}

#[cfg(any(unix, windows))]
fn abi_major(path: &std::path::Path, name: &str) -> Result<u16, String> {
    use std::ffi::CString;

    let lib = platform::Library::open(path)?;
    for prefix in [name.trim_start_matches("lib"), name] {
        let symbol = CString::new(format!("{prefix}_abi")).unwrap();
        let address = lib.symbol(&symbol);
        if !address.is_null() {
            // Matches ap_abi_info in rustlibs/ap_abi.h.
            let mut info = ap_abi::info();
            info.abi_major = 0;
            let abi: unsafe extern "C" fn(*mut ap_abi::AbiInfo) -> i32 =
                unsafe { std::mem::transmute(address) };
            let status = unsafe { abi(&mut info) };
            if status != ap_abi::ERR_OK
                || info.abi_major != ap_abi::ABI_MAJOR
                || info.size != std::mem::size_of::<ap_abi::AbiInfo>() as u32
            {
                return Err(format!(
                    "incompatible ABI: status {status}, major {}, size {}",
                    info.abi_major, info.size
                ));
            }
            return Ok(info.abi_major);
        }
    }
    Err(format!("missing ABI symbol for {name}"))
}

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg(any(unix, windows))]
mod platform;
