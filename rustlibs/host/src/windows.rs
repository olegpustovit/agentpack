use std::ffi::{c_char, c_void, CStr};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;
use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

#[path = "windows/private.rs"]
mod private;
pub(crate) use private::{
    create_directory_exclusive, open_private, private_directory, private_file,
    private_sqlite_sidecar, validate_private,
};
#[path = "windows/staging.rs"]
pub(crate) mod staging;
#[path = "windows/gateway.rs"]
mod gateway;
pub(crate) use gateway::{cancel_gateway, spawn_gateway, GatewayChild};

pub(crate) fn detach(command: &mut Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

type Module = *mut c_void;
const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(path: *const u16, file: *mut c_void, flags: u32) -> Module;
    fn GetProcAddress(module: Module, name: *const c_char) -> *mut c_void;
    fn FreeLibrary(module: Module) -> i32;
}

pub struct Library(Module);

impl Library {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
        if path.contains(&0) {
            return Err("DLL path contains a null character".into());
        }
        path.push(0);
        let module = unsafe {
            LoadLibraryExW(
                path.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Self(module))
    }

    pub fn symbol(&self, name: &CStr) -> *mut c_void {
        unsafe { GetProcAddress(self.0, name.as_ptr()) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}
