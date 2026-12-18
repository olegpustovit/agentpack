use std::{
    io::{self, Read},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(super) struct Probe {
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
    pub(super) code: Option<i32>,
}

pub(super) fn probe(command: &mut Command, seconds: u64) -> Result<Probe, String> {
    run(command, seconds, Stdio::null())
}

pub(super) fn run(command: &mut Command, seconds: u64, stdin: Stdio) -> Result<Probe, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "could not run OMP")?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let drain = |input: Box<dyn Read + Send>, limit: usize| {
        let (send, receive) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = input;
            let mut bytes = Vec::new();
            let result = reader
                .by_ref()
                .take((limit + 1) as u64)
                .read_to_end(&mut bytes)
                .and_then(|_| io::copy(&mut reader, &mut io::sink()));
            let _ = send.send(result.map(|_| bytes));
        });
        receive
    };
    let out = drain(Box::new(stdout), 256 << 10);
    let err = drain(Box::new(stderr), 64 << 10);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            result => {
                #[cfg(unix)]
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(child.id() as i32),
                    nix::sys::signal::Signal::SIGKILL,
                );
                let _ = child.kill();
                let _ = child.wait();
                return Err(if result.is_ok() {
                    format!("probe timed out after {seconds}s")
                } else {
                    "could not wait for OMP".into()
                });
            }
        }
    };
    let capture = |rx: mpsc::Receiver<io::Result<Vec<u8>>>| {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| format!("probe timed out after {seconds}s"))
    };
    Ok(Probe {
        stdout: capture(out)?,
        stderr: capture(err)?,
        code: status.code(),
    })
}

impl Probe {
    pub(super) fn success(&self) -> Result<&[u8], String> {
        if self.code != Some(0) {
            return Err(format!(
                "native probe exited with status {}",
                self.code.unwrap_or(-1)
            ));
        }
        if self.stdout.len() > 256 << 10 || self.stderr.len() > 64 << 10 {
            return Err("native probe output exceeded capture limit".into());
        }
        Ok(&self.stdout)
    }
}
