use super::*;
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
};
use windows_sys::Win32::{
    Storage::FileSystem::*,
    System::{Console::*, JobObjects::*},
};

pub(in crate::gateway) fn recover_app_process(_: &[u8]) -> Result<()> {
    // The app worker owns a Windows Job with kill-on-close.
    Ok(())
}

pub fn identity(path: &Path) -> Result<String> {
    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !file.metadata()?.is_dir() {
        return Err("not a directory".into());
    }
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(format!(
        "{:x}:{:x}:{:x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

pub fn signal(pid: u32) -> Result<()> {
    unsafe {
        FreeConsole();
        if AttachConsole(pid) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let result = GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
        FreeConsole();
        if result == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}

pub struct Job(OwnedHandle);
impl Job {
    pub fn assign(handle: RawHandle) -> Result<Self> {
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            let job = Self(OwnedHandle::from_raw_handle(raw));
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            ) == 0
                || AssignProcessToJobObject(raw, handle) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
            Ok(job)
        }
    }
    pub fn kill(&self) -> Result<()> {
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}
pub struct Pty {
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Box<dyn Write + Send>>,
    job: Job,
    pid: u32,
}
pub struct Child(Box<dyn portable_pty::Child + Send + Sync>);
impl Child {
    pub fn status(&mut self) -> Result<Option<i32>> {
        Ok(self.0.try_wait()?.map(|s| s.exit_code() as i32))
    }
}
fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        ..Default::default()
    }
}
impl Pty {
    pub fn start(
        cmd: Command,
        rows: u16,
        columns: u16,
        _: bool,
    ) -> Result<(Self, Child, Box<dyn Read + Send>)> {
        let mut command = CommandBuilder::new(cmd.get_program());
        command.args(cmd.get_args());
        command.cwd(cmd.get_current_dir().unwrap());
        command.env_clear();
        for (k, v) in cmd.get_envs() {
            if let Some(value) = v {
                command.env(k, value);
            }
        }
        let pair = portable_pty::native_pty_system()
            .openpty(size(rows, columns))
            .map_err(|e| e.to_string())?;
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| e.to_string())?;
        let pid = child.process_id().ok_or("missing ConPTY child")?;
        let job = Job::assign(child.as_raw_handle().ok_or("missing ConPTY handle")?).inspect_err(
            |_| {
                let _ = child.kill();
            },
        )?;
        Ok((
            Self {
                master: Mutex::new(Some(pair.master)),
                writer: Mutex::new(writer),
                job,
                pid,
            },
            Child(child),
            reader,
        ))
    }
    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        self.master
            .lock()
            .unwrap()
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .resize(size(rows, columns))
            .map_err(io::Error::other)
    }
    pub fn shell_command(&self) -> Option<&'static str> {
        None
    }
    pub fn write(&self, data: &[u8]) -> io::Result<()> {
        self.writer.lock().unwrap().write_all(data)
    }
    pub fn stop(&self, force: bool, _: bool) -> Result<()> {
        if !force
            && Command::new(std::env::current_exe()?)
                .arg("session-signal")
                .arg(self.pid.to_string())
                .status()?
                .success()
        {
            return Ok(());
        }
        self.job.kill()?;
        self.master.lock().unwrap().take();
        Ok(())
    }
}
pub fn read(
    reader: &mut Box<dyn Read + Send>,
    buf: &mut [u8],
    _: &AtomicBool,
) -> io::Result<usize> {
    reader.read(buf)
}
