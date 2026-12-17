use nix::{
    sys::signal::{kill, sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal},
    unistd::Pid,
};
use std::{
    io,
    process::{Child, ExitStatus},
    sync::atomic::{AtomicU8, Ordering},
};

static PENDING: AtomicU8 = AtomicU8::new(0);
const SIGNALS: [Signal; 3] = [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP];

pub(super) struct Signals(Vec<(Signal, SigAction)>);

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

impl Drop for Signals {
    fn drop(&mut self) {
        for (signal, action) in self.0.drain(..).rev() {
            let _ = unsafe { sigaction(signal, &action) };
        }
    }
}

extern "C" fn receive(signal: libc::c_int) {
    // The terminal sends SIGINT directly to both processes; only the child acts on it.
    if signal == libc::SIGTERM {
        PENDING.fetch_or(1 << 1, Ordering::Relaxed);
    } else if signal == libc::SIGHUP {
        PENDING.fetch_or(1 << 2, Ordering::Relaxed);
    }
}
