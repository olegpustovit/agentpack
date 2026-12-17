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
    pub fn start(mut cmd: Command, rows: u16, columns: u16) -> Result<(Self, Child, File)> {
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
            cmd.pre_exec(|| {
                setsid()?;
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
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
        if force {
            // Job-control shells put each pipeline in a separate process group.
            if let Ok(list) = Command::new("/bin/ps").args(["-axo", "pgid="]).output() {
                let groups = String::from_utf8_lossy(&list.stdout)
                    .split_whitespace()
                    .filter_map(|s| s.parse::<i32>().ok())
                    .collect::<std::collections::BTreeSet<_>>();
                for group in groups {
                    if group > 1 && unsafe { libc::getsid(group) } == self.pid.as_raw() {
                        let _ = killpg(Pid::from_raw(group), sig);
                    }
                }
            }
        }
        match killpg(self.pid, sig) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
            Err(e) => Err(e.into()),
        }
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
