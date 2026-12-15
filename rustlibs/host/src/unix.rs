use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) use std::process::Child as GatewayChild;

pub(crate) fn spawn_gateway(mut command: Command, log: File) -> io::Result<GatewayChild> {
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    detach(&mut command);
    command.spawn()
}

pub(crate) fn cancel_gateway(child: &mut GatewayChild) {
    let _ = child.kill();
    let _ = child.wait();
}

const RTLD_NOW: c_int = 2;

#[cfg_attr(any(target_os = "linux", target_os = "android"), link(name = "dl"))]
unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn dlclose(handle: *mut c_void) -> c_int;
}

pub(crate) fn detach(command: &mut Command) {
    unsafe extern "C" {
        fn setsid() -> c_int;
    }
    // setsid and the errno read are safe between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

pub struct Library(*mut c_void);

impl Library {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
        let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            let error = unsafe { dlerror() };
            return Err(if error.is_null() {
                "dlopen failed".into()
            } else {
                unsafe { CStr::from_ptr(error) }
                    .to_string_lossy()
                    .into_owned()
            });
        }
        Ok(Self(handle))
    }

    pub fn symbol(&self, name: &CStr) -> *mut c_void {
        unsafe { dlsym(self.0, name.as_ptr()) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { dlclose(self.0) };
    }
}
