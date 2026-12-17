use std::io::{Read, Seek};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn probe(
    program: &str,
    args: &[&str],
    deadline: Instant,
    capture: bool,
) -> Option<String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let mut log = if capture {
        let log = tempfile::tempfile().ok()?;
        command.stdout(log.try_clone().ok()?);
        Some(log)
    } else {
        command.stdout(Stdio::null());
        None
    };
    if !run(&mut command, deadline).ok()?.success() {
        return None;
    }
    let mut output = String::new();
    if let Some(log) = log.as_mut() {
        log.rewind().ok()?;
        log.take(32 * 1024).read_to_string(&mut output).ok()?;
    }
    Some(output)
}

pub(super) fn run(
    command: &mut Command,
    deadline: Instant,
) -> std::io::Result<std::process::ExitStatus> {
    let mut child = command.spawn()?;
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                break std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "service manager timed out",
                )
            }
            Err(error) => break error,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}
