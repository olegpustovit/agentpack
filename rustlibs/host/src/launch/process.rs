#[cfg(unix)]
use nix::{
    sys::signal::{kill, sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal},
    unistd::Pid,
};
use std::{
    ffi::OsString,
    io,
    path::Path,
    process::{Child, Command, ExitStatus},
};

#[cfg(unix)]
use std::{env, os::unix::ffi::OsStringExt, path::PathBuf, sync::atomic::{AtomicU8, Ordering}};
#[cfg(windows)]
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

pub(super) fn command(
    target: &str,
    variable: &str,
    default: &str,
    workspace: &Path,
) -> Result<Command, String> {
    #[cfg(windows)]
    let executable = super::resolve_binary(variable, default)
        .and_then(|path| std::path::absolute(path).map_err(|error| error.to_string()))
        .map_err(|error| format!("resolve {target} executable: {error}"))?;
    #[cfg(unix)]
    let executable = env::var_os(variable)
        .filter(|path| !path.is_empty())
        .map_or_else(|| PathBuf::from(default), PathBuf::from);
    #[cfg(unix)]
    let executable = if executable.components().count() > 1 {
        executable
            .canonicalize()
            .map_err(|error| format!("resolve {target} executable: {error}"))?
    } else {
        executable
    };
    let mut command = Command::new(executable);
    command
        .current_dir(workspace)
        .env("PWD", workspace)
        .env_remove("AGENTPACK_SESSION_WORKER")
        .env_remove("AGENTPACK_SESSION_ID");
    Ok(command)
}

pub(super) fn arguments(plan: &[u8]) -> impl Iterator<Item = OsString> + '_ {
    plan.split(|byte| *byte == 0).map(argument)
}

pub(super) fn argument(arg: &[u8]) -> OsString {
    #[cfg(unix)]
    return OsString::from_vec(arg.to_vec());
    #[cfg(windows)]
    OsString::from(String::from_utf8_lossy(arg).into_owned())
}

#[cfg(unix)]
static PENDING: AtomicU8 = AtomicU8::new(0);
#[cfg(unix)]
const SIGNALS: [Signal; 3] = [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP];

#[cfg(unix)]
pub(super) struct Signals(Vec<(Signal, SigAction)>);

#[cfg(unix)]
impl Signals {
    pub(super) fn install() -> Result<Self, String> {
        let mut installed = Self(Vec::new());
        let action = SigAction::new(
            SigHandler::Handler(receive),
            SaFlags::SA_RESTART,
            SigSet::empty(),
        );
        for signal in SIGNALS {
            let old = unsafe { sigaction(signal, &action) }.map_err(|error| error.to_string())?;
            installed.0.push((signal, old));
        }
        Ok(installed)
    }

    pub(super) fn poll(child: &mut Child) -> io::Result<Option<ExitStatus>> {
        let status = child.try_wait()?;
        let pending = PENDING.swap(0, Ordering::Relaxed);
        if status.is_none() {
            for (index, signal) in SIGNALS.into_iter().enumerate().skip(1) {
                // The caller alone reaps this child, so the PID cannot be reused within this check.
                if pending & (1 << index) != 0 {
                    let _ = kill(Pid::from_raw(child.id() as i32), signal);
                }
            }
        }
        Ok(status)
    }
}

#[cfg(unix)]
impl Drop for Signals {
    fn drop(&mut self) {
        for (signal, action) in self.0.drain(..).rev() {
            let _ = unsafe { sigaction(signal, &action) };
        }
    }
}

#[cfg(unix)]
extern "C" fn receive(signal: libc::c_int) {
    // The terminal sends SIGINT directly to both processes; only the child acts on it.
    if signal == libc::SIGTERM {
        PENDING.fetch_or(1 << 1, Ordering::Relaxed);
    } else if signal == libc::SIGHUP {
        PENDING.fetch_or(1 << 2, Ordering::Relaxed);
    }
}

#[cfg(windows)]
pub(super) struct Signals;

#[cfg(windows)]
impl Signals {
    pub(super) fn install() -> Result<Self, String> {
        if unsafe { SetConsoleCtrlHandler(Some(receive), 1) } == 0 {
            return Err(format!("register console handler: {}", io::Error::last_os_error()));
        }
        Ok(Self)
    }

    pub(super) fn poll(child: &mut Child) -> io::Result<Option<ExitStatus>> {
        child.try_wait()
    }
}

#[cfg(windows)]
impl Drop for Signals {
    fn drop(&mut self) {
        unsafe { SetConsoleCtrlHandler(Some(receive), 0) };
    }
}

#[cfg(windows)]
unsafe extern "system" fn receive(event: u32) -> i32 {
    // The console delivers these events directly to the child as well.
    i32::from(matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT))
}
