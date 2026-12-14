use std::cmp::Ordering;
use std::env;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::process::{Command, ExitStatus};
use std::ptr;
use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::CompareStringOrdinal;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

pub(crate) struct GatewayChild(OwnedHandle);

impl GatewayChild {
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        unsafe {
            match WaitForSingleObject(self.0.as_raw_handle(), 0) {
                WAIT_TIMEOUT => Ok(None),
                WAIT_OBJECT_0 => {
                    let mut code = 0;
                    if GetExitCodeProcess(self.0.as_raw_handle(), &mut code) == 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(Some(ExitStatus::from_raw(code)))
                }
                _ => Err(io::Error::last_os_error()),
            }
        }
    }
}

pub(crate) fn cancel_gateway(child: &mut GatewayChild) {
    unsafe {
        if TerminateProcess(child.0.as_raw_handle(), 1) != 0 {
            WaitForSingleObject(child.0.as_raw_handle(), INFINITE);
        }
    }
}

pub(crate) fn spawn_gateway(command: Command, log: File) -> io::Result<GatewayChild> {
    let executable = command.get_program().encode_wide().collect::<Vec<_>>();
    let mut line = Vec::new();
    line.push(b'"' as u16);
    line.extend_from_slice(&executable);
    line.push(b'"' as u16);
    // The launcher supplies fixed flags and a numeric loopback address.
    for arg in command.get_args() {
        line.push(b' ' as u16);
        line.extend(arg.encode_wide());
    }
    line.push(0);
    let executable = [executable.as_slice(), &[0]].concat();
    let environment = environment(&command);
    let input = duplicate_inheritable(&File::open(r"\\.\NUL")?)?;
    let output = duplicate_inheritable(&log)?;
    let handles = [input.as_raw_handle(), output.as_raw_handle()];

    // Inherit only the gateway's stdio. Keeping the caller's capture pipes open hangs launchers.
    let mut size = 0;
    unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
    let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
    let attributes = storage.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = AttributeList(attributes);
    if unsafe {
        UpdateProcThreadAttribute(
            attributes.0,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(),
            size_of_val(&handles),
            ptr::null_mut(),
            ptr::null(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[1];
    startup.lpAttributeList = attributes.0;
    let mut process = PROCESS_INFORMATION::default();
    unsafe {
        if CreateProcessW(
            executable.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_NEW_PROCESS_GROUP
                | CREATE_NO_WINDOW,
            environment.as_ptr().cast(),
            ptr::null(),
            &startup.StartupInfo,
            &mut process,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(OwnedHandle::from_raw_handle(process.hThread));
        Ok(GatewayChild(OwnedHandle::from_raw_handle(process.hProcess)))
    }
}

struct AttributeList(LPPROC_THREAD_ATTRIBUTE_LIST);

impl Drop for AttributeList {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0) }
    }
}

fn duplicate_inheritable(file: &File) -> io::Result<OwnedHandle> {
    unsafe {
        let process = GetCurrentProcess();
        let mut handle = ptr::null_mut();
        if DuplicateHandle(
            process,
            file.as_raw_handle(),
            process,
            &mut handle,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

fn environment(command: &Command) -> Vec<u16> {
    let mut entries: Vec<(Vec<u16>, Vec<u16>)> = env::vars_os()
        .map(|(key, value)| (key.encode_wide().collect(), value.encode_wide().collect()))
        .collect();
    for (key, value) in command.get_envs() {
        let key: Vec<u16> = key.encode_wide().collect();
        entries.retain(|(old, _)| compare(old, &key) != Ordering::Equal);
        if let Some(value) = value {
            entries.push((key, value.encode_wide().collect()));
        }
    }
    entries.sort_unstable_by(|(a, _), (b, _)| compare(a, b));
    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(key);
        block.push(b'=' as u16);
        block.extend(value);
        block.push(0);
    }
    block.push(0);
    block
}

fn compare(a: &[u16], b: &[u16]) -> Ordering {
    let result =
        unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) };
    result.cmp(&2)
}
