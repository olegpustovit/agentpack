use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const CASE_LIMIT: Duration = Duration::from_secs(5);
const RUN_LIMIT: Duration = Duration::from_secs(60);

fn run_child(
    command: &mut Command,
    deadline: Instant,
    capture: bool,
) -> io::Result<(ExitStatus, String)> {
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "deadline exceeded");
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    if capture {
        command.stdout(Stdio::piped());
    }
    let mut child = command.spawn()?;
    let output = child.stdout.take().map(|mut stdout| {
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut output = String::new();
            let result = stdout.read_to_string(&mut output).map(|_| output);
            let _ = sender.send(result);
        });
        receiver
    });
    let status = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            child.wait()?;
            return Err(timed_out());
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    };
    let output = match output {
        Some(output) => output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => timed_out(),
                std::sync::mpsc::RecvTimeoutError::Disconnected => io::Error::other(error),
            })??,
        None => String::new(),
    };
    Ok((status, output))
}

// Read a string field from Cargo's compact, newline-delimited artifact records.
fn artifact_path(line: &str, key: &str) -> Result<String, String> {
    let malformed = || format!("invalid Cargo artifact {key}");
    let (_, value) = line
        .split_once(&format!("\"{key}\":\""))
        .ok_or_else(malformed)?;
    let mut chars = value.chars();
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        path.push(match ch {
            '"' => return Ok(path),
            '\\' => match chars.next() {
                Some(ch @ ('"' | '\\' | '/')) => ch,
                Some('b') => '\x08',
                Some('f') => '\x0c',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| malformed())?;
                    char::from_u32(code).ok_or_else(malformed)?
                }
                _ => return Err(malformed()),
            },
            ch => ch,
        });
    }
    Err(malformed())
}

fn run() -> Result<bool, String> {
    let deadline = Instant::now() + RUN_LIMIT;
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !matches!(args.as_slice(), [flag, package, ..]
        if flag == "-p" && !package.starts_with('-') && !package.contains(['*', '?', '[', ']'])
            && args[2..].iter().all(|arg| !arg.starts_with('-')))
    {
        return Err("usage: cargo t -p PACKAGE [FILTER ...]".into());
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    // shortcut: --no-run discovers libtest binaries; doctests need separate rustdoc support.
    let (status, artifacts) = run_child(
        Command::new(cargo).args([
            "test",
            "--locked",
            "--no-run",
            "--message-format=json-render-diagnostics",
            "-p",
            &args[1],
        ]),
        deadline,
        true,
    )
    .map_err(|error| format!("building tests: {error}"))?;
    if !status.success() {
        return Err(format!("building tests failed ({status})"));
    }

    let mut slowest = Vec::new();
    let mut passed = true;
    for artifact in artifacts.lines().filter(|line| {
        line.starts_with("{\"reason\":\"compiler-artifact\",")
            && line.contains("\"executable\":\"")
            && line
                .split_once("\"profile\":{")
                .and_then(|(_, profile)| profile.split_once('}'))
                .is_some_and(|(profile, _)| profile.contains("\"test\":true"))
    }) {
        let executable = artifact_path(artifact, "executable")?;
        let manifest = artifact_path(artifact, "manifest_path")?;
        let directory = Path::new(&manifest)
            .parent()
            .ok_or("invalid manifest path")?;
        let mut command = Command::new(&executable);
        command
            .current_dir(directory)
            .args(["--list", "--test", "--"]);
        command.args(&args[2..]);
        let (status, cases) = run_child(&mut command, deadline, true)
            .map_err(|error| format!("listing {executable}: {error}"))?;
        if !status.success() {
            return Err(format!("listing {executable} failed ({status})"));
        }
        for name in cases.lines().filter_map(|line| line.strip_suffix(": test")) {
            let start = Instant::now();
            if start >= deadline {
                eprintln!("60-second run deadline exceeded before {name}");
                passed = false;
                break;
            }
            let case_deadline = start + CASE_LIMIT;
            let result = run_child(
                Command::new(&executable)
                    .current_dir(directory)
                    .args(["--exact", "--", name]),
                deadline.min(case_deadline),
                false,
            );
            slowest.push((start.elapsed(), name.to_owned()));
            match result {
                Ok((status, _)) if status.success() => {}
                Ok((status, _)) => {
                    eprintln!("{name} failed ({status})");
                    passed = false;
                }
                Err(error) => {
                    eprintln!("{name}: {error}");
                    passed = false;
                }
            }
            if Instant::now() >= deadline {
                eprintln!("60-second run deadline exceeded");
                break;
            }
        }
        if Instant::now() >= deadline {
            passed = false;
            break;
        }
    }
    if slowest.is_empty() {
        println!("No tests matched");
        return Ok(passed);
    }
    slowest.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    println!("\nSlowest cases");
    for (duration, name) in slowest.iter().take(10) {
        println!("  {:>8.3?}  {name}", duration);
    }
    Ok(passed)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("cargo t: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kills_and_reaps_timed_out_child() {
        const CHILD: &str = "AP_T_TIMEOUT_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            loop {
                thread::park();
            }
        }
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .env(CHILD, "1")
            .args(["--exact", "tests::kills_and_reaps_timed_out_child"]);
        child.stdout(Stdio::null());
        let result = run_child(
            &mut child,
            Instant::now() + Duration::from_millis(25),
            false,
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
