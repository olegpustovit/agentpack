use super::*;
use nix::{
    fcntl::{fcntl, FcntlArg, FdFlag, OFlag},
    libc,
    poll::{poll, PollFd, PollFlags},
    pty::{openpty, Winsize},
    sys::signal::{killpg, Signal},
    unistd::{setsid, tcgetpgrp, Pid},
};
use std::{
    fs::File,
    os::{
        fd::{AsFd, AsRawFd},
        unix::{fs::MetadataExt, process::CommandExt},
    },
};

#[cfg(target_os = "linux")]
fn app_boot() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

#[cfg(target_os = "linux")]
fn app_birth(pid: i32) -> Result<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let start = stat
        .rsplit_once(')')
        .and_then(|(_, s)| s.split_whitespace().nth(19))
        .ok_or("app birth unavailable")?;
    Ok(format!("{}:{start}", app_boot()?))
}

#[cfg(target_os = "macos")]
fn app_birth(pid: i32) -> Result<String> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    if unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return Err("app birth unavailable".into());
    }
    let info = unsafe { info.assume_init() };
    Ok((info.pbi_start_tvsec * 1_000_000_000 + info.pbi_start_tvusec * 1000).to_string())
}

#[cfg(target_os = "linux")]
fn app_rebooted(birth: &str) -> Result<bool> {
    let (boot, ticks) = birth.split_once(':').ok_or("invalid app birth")?;
    let _: u64 = ticks.parse()?;
    Ok(boot != app_boot()?)
}

#[cfg(target_os = "macos")]
fn app_rebooted(birth: &str) -> Result<bool> {
    let started: i64 = birth.parse()?;
    let mut boot = std::mem::MaybeUninit::<libc::timeval>::uninit();
    let mut len = std::mem::size_of::<libc::timeval>();
    let code = unsafe {
        libc::sysctlbyname(
            c"kern.boottime".as_ptr(),
            boot.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if code != 0 || len != std::mem::size_of::<libc::timeval>() {
        return Err("app boot time unavailable".into());
    }
    let boot = unsafe { boot.assume_init() };
    Ok(started < boot.tv_sec * 1_000_000_000 + i64::from(boot.tv_usec) * 1000)
}

pub(in crate::gateway) fn recover_app_process(record: &[u8]) -> Result<()> {
    use nix::{errno::Errno, sys::signal::kill};
    #[derive(Deserialize)]
    struct Recorded {
        #[serde(rename = "PID")]
        pid: i32,
        #[serde(rename = "Birth")]
        birth: String,
    }
    let recorded: Recorded = serde_json::from_slice(record)?;
    if recorded.pid < 2 || recorded.birth.is_empty() {
        return Err("invalid app process identity".into());
    }
    if app_rebooted(&recorded.birth)? {
        return Ok(());
    }
    let pid = Pid::from_raw(recorded.pid);
    let owned = || -> Result<bool> {
        match killpg(pid, None) {
            Err(Errno::ESRCH) => return Ok(false),
            Err(e) if e != Errno::EPERM => return Err(e.into()),
            _ => {}
        }
        match app_birth(recorded.pid) {
            Ok(birth) => Ok(birth == recorded.birth),
            // An exited leader's PID cannot be reused until its surviving group also exits.
            Err(_) if kill(pid, None) == Err(Errno::ESRCH) => Ok(true),
            Err(e) => Err(e),
        }
    };
    for (signal, grace) in [(Signal::SIGTERM, 5), (Signal::SIGKILL, 1)] {
        if !owned()? {
            return Ok(());
        }
        match killpg(pid, signal) {
            Ok(()) => {}
            Err(Errno::ESRCH) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let deadline = Instant::now() + Duration::from_secs(grace);
        while Instant::now() < deadline {
            if !owned()? {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    Err("app process group is still running".into())
}

pub fn identity(path: &Path) -> Result<String> {
    let meta = path.metadata()?;
    if !meta.is_dir() {
        return Err("not a directory".into());
    }
    Ok(format!("{:x}", meta.ino()))
}

pub fn signal(_: u32) -> Result<()> {
    Err("terminal sharing is not supported on this platform".into())
}

#[cfg(target_os = "linux")]
fn process_ids() -> io::Result<Vec<i32>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir("/proc")? {
        if let Ok(pid) = entry?.file_name().to_string_lossy().parse() {
            ids.push(pid);
        }
    }
    Ok(ids)
}

#[cfg(target_os = "macos")]
fn process_ids() -> io::Result<Vec<i32>> {
    let mut ids = vec![0i32; 1024];
    loop {
        let count = unsafe {
            libc::proc_listallpids(
                ids.as_mut_ptr().cast(),
                std::mem::size_of_val(ids.as_slice()) as i32,
            )
        };
        if count <= 0 {
            return Err(io::Error::last_os_error());
        }
        if (count as usize) < ids.len() {
            ids.truncate(count as usize);
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}

pub struct Pty {
    master: File,
    pid: Pid,
}
pub struct Child(std::process::Child);
impl Child {
    pub fn status(&mut self) -> Result<Option<i32>> {
        Ok(self.0.try_wait()?.map(|s| s.code().unwrap_or(-1)))
    }
}
fn size(rows: u16, columns: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Pty {
    pub fn start(
        mut cmd: Command,
        rows: u16,
        columns: u16,
        controlling: bool,
    ) -> Result<(Self, Child, File)> {
        let pair = openpty(Some(&size(rows, columns)), None)?;
        for fd in [&pair.master, &pair.slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC))?;
        }
        fcntl(&pair.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        let reader = pair.master.try_clone()?;
        cmd.stdin(pair.slave.try_clone()?)
            .stdout(pair.slave.try_clone()?)
            .stderr(pair.slave);
        // Child stdio already points to the slave. Only async-signal-safe syscalls here.
        unsafe {
            cmd.pre_exec(move || {
                setsid()?;
                if controlling && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        Ok((
            Self {
                master: pair.master.into(),
                pid: Pid::from_raw(child.id() as i32),
            },
            Child(child),
            reader.into(),
        ))
    }
    pub fn record_listening_ports(&self, dir: &Path) {
        let pid = self.pid.to_string();
        let Some(output) = crate::gateway::service_process::probe(
            "lsof",
            &["-nP", "-a", "-g", &pid, "-iTCP", "-sTCP:LISTEN", "-Fn"],
            Instant::now() + Duration::from_millis(750),
            true,
        ) else {
            return;
        };
        let ports = listening_ports(&output);
        if publish_private(&dir.join("ports.json"), json!(ports).to_string().as_bytes()).is_err() {
            failure("app.listening_ports", 1, "");
        }
    }

    pub fn record_app(&self, dir: &Path) -> Result<()> {
        let pid = self.pid.as_raw();
        let birth = app_birth(pid)?;
        publish_private(
            &dir.join("child.json"),
            json!({"PID":pid,"Birth":birth}).to_string().as_bytes(),
        )?;
        Ok(())
    }
    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        if unsafe {
            libc::ioctl(
                self.master.as_raw_fd(),
                libc::TIOCSWINSZ,
                &size(rows, columns),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    pub fn shell_command(&self) -> Option<&'static str> {
        tcgetpgrp(&self.master)
            .ok()
            .filter(|p| p.as_raw() > 0)
            .map(|p| if p == self.pid { "idle" } else { "running" })
    }
    pub fn write(&self, mut data: &[u8]) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(1);
        while !data.is_empty() {
            match (&self.master).write(data) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let left = end.saturating_duration_since(Instant::now()).as_millis() as u16;
                    if left == 0
                        || poll(
                            &mut [PollFd::new(self.master.as_fd(), PollFlags::POLLOUT)],
                            left,
                        )? == 0
                    {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    pub fn stop(&self, force: bool, shell: bool) -> Result<()> {
        let sig = if force {
            Signal::SIGKILL
        } else if shell {
            Signal::SIGHUP
        } else {
            Signal::SIGTERM
        };
        let signal_group = |group| match killpg(group, sig) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(e) => Err(e),
        };
        signal_group(self.pid)?;
        if force {
            // A pipeline can outlive both its group leader and the job-control shell.
            let mut groups = std::collections::BTreeSet::new();
            for pid in process_ids()? {
                let group = unsafe { libc::getpgid(pid) };
                if group > 1
                    && group != self.pid.as_raw()
                    && unsafe { libc::getsid(pid) } == self.pid.as_raw()
                    && groups.insert(group)
                {
                    signal_group(Pid::from_raw(group))?;
                }
            }
        }
        Ok(())
    }
}

pub fn read(reader: &mut File, buf: &mut [u8], finished: &AtomicBool) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.raw_os_error() == Some(libc::EIO) => return Ok(0),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if finished.load(Ordering::Acquire) {
                    return Ok(0);
                }
                poll(
                    &mut [PollFd::new(reader.as_fd(), PollFlags::POLLIN)],
                    250u16,
                )?;
            }
            other => return other,
        }
    }
}

fn listening_ports(output: &str) -> std::collections::BTreeSet<u16> {
    output
        .lines()
        .filter_map(|line| {
            let (_, port) = line.strip_prefix('n')?.rsplit_once(':')?;
            port.parse().ok()
        })
        .collect()
}

#[test]
fn listening_ports_include_ipv6_and_collapse_duplicates() {
    let ports = listening_ports("p123\nn[::1]:8000\nn127.0.0.1:8000\nn*:3000\nn*:invalid");
    assert_eq!(ports.into_iter().collect::<Vec<_>>(), [3000, 8000]);
}

#[test]
fn shutdown_kills_nested_job_after_shell_exits() -> Result<()> {
    let mut cmd = Command::new("/bin/sh");
    // The background job keeps the slave open even after the session leader exits.
    cmd.args(["-c", "set -m; trap '' HUP; sleep 4 & echo $!; wait"]);
    let (pty, mut child, mut reader) = Pty::start(cmd, 24, 80, true)?;
    assert_eq!(
        poll(
            &mut [PollFd::new(reader.as_fd(), PollFlags::POLLIN)],
            1000u16
        )?,
        1
    );
    let mut buf = [0; 128];
    let n = reader.read(&mut buf)?;
    let pid = std::str::from_utf8(&buf[..n])?.trim().parse::<i32>()?;
    child.0.kill()?;
    child.0.wait()?;
    let group = unsafe { libc::getpgid(pid) };
    pty.stop(true, true)?;
    assert_eq!(group, pid);
    let mut poll_fd = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
    assert_eq!(poll(&mut poll_fd, 1000u16)?, 1);
    assert!(poll_fd[0]
        .revents()
        .unwrap()
        .intersects(PollFlags::POLLHUP | PollFlags::POLLIN));
    Ok(())
}
