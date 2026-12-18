//! Bounded command capture for Code Mode, using the worker's process groups.
use super::super::*;
use std::io::PipeReader;
use std::net::TcpStream;
use std::process::Stdio;

const LIMIT: usize = 1 << 20;
const DRAIN: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Tail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl Tail {
    fn add(&mut self, data: &[u8]) {
        let count = (self.bytes.len() + data.len()).saturating_sub(LIMIT);
        self.truncated |= count > 0;
        let existing = count.min(self.bytes.len());
        self.bytes.drain(..existing);
        self.bytes.extend(&data[count - existing..]);
    }

    fn text(mut self, secrets: &[&str]) -> String {
        let mut text = String::from_utf8_lossy(self.bytes.make_contiguous()).into_owned();
        for secret in secrets {
            text = text.replace(secret, "[redacted]");
        }
        text
    }
}

#[cfg(unix)]
fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/bash");
    command.args(["-c", script]);
    command
}

#[cfg(windows)]
fn shell(script: &str) -> Command {
    use base64::Engine as _;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let encoded = format!("[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n{script}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let encoded = base64::engine::general_purpose::STANDARD.encode(encoded);
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded]);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(unix)]
fn nonblocking(reader: &PipeReader) -> io::Result<()> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    let flags = OFlag::from_bits_truncate(fcntl(reader, FcntlArg::F_GETFL)?);
    fcntl(reader, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

#[cfg(windows)]
fn nonblocking(_: &PipeReader) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn pipe_read(reader: &mut PipeReader, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_BROKEN_PIPE;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let mut count = 0;
    let ok = unsafe {
        PeekNamedPipe(
            reader.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut count,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
            Ok(0)
        } else {
            Err(error)
        };
    }
    if count == 0 {
        return Err(io::Error::from(io::ErrorKind::WouldBlock));
    }
    let read = buf.len().min(count as usize);
    reader.read(&mut buf[..read])
}

#[cfg(unix)]
fn pipe_read(reader: &mut PipeReader, buf: &mut [u8]) -> io::Result<usize> {
    reader.read(buf)
}

fn capture(
    reader: &mut Option<PipeReader>,
    tail: &mut Tail,
    combined: &mut Tail,
) -> io::Result<bool> {
    let Some(open) = reader.as_mut() else {
        return Ok(false);
    };
    let mut buf = [0; 8192];
    // Bound a round so a writer producing output continuously cannot starve the other pipe or cancellation.
    let mut read = false;
    for _ in 0..8 {
        match pipe_read(open, &mut buf) {
            Ok(0) => {
                *reader = None;
                break;
            }
            Ok(n) => {
                tail.add(&buf[..n]);
                combined.add(&buf[..n]);
                read = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(read)
}

pub(in crate::gateway) fn alive(socket: Option<&TcpStream>) -> bool {
    let Some(socket) = socket else {
        return true;
    };
    let mut byte = [0];
    match socket.peek(&mut byte) {
        Ok(n) => n != 0,
        Err(e) => matches!(
            e.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ),
    }
}

pub(in crate::gateway) fn run(
    dir: &Path,
    env: &BTreeMap<String, String>,
    script: &str,
    timeout: Duration,
    alive: impl Fn() -> bool,
) -> Result<Value> {
    let mut command = shell(script);
    let (stdout, out) = io::pipe()?;
    let (stderr, err) = io::pipe()?;
    nonblocking(&stdout)?;
    nonblocking(&stderr)?;
    command
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    let (group, mut child) =
        terminal::Group::spawn(&mut command).map_err(|e| format!("start shell: {e}"))?;
    // The Command also owns the configured writers.
    drop(command);
    let (mut stdout, mut stderr) = (Some(stdout), Some(stderr));
    let (mut out, mut err, mut all) = (Tail::default(), Tail::default(), Tail::default());
    let deadline = Instant::now() + timeout;
    let mut ended: Option<(i32, Instant)> = None;
    let result: Result<(i32, bool)> = (|| loop {
        let io =
            capture(&mut stdout, &mut out, &mut all)? | capture(&mut stderr, &mut err, &mut all)?;
        if let Some((code, drain)) = ended {
            if stdout.is_none() && stderr.is_none() {
                break Ok((code, false));
            }
            if Instant::now() >= drain {
                break Ok((code, true));
            }
        } else if let Some(exit) = child.try_wait()? {
            let _ = group.kill();
            ended = Some((exit.code().unwrap_or(-1), Instant::now() + DRAIN));
        } else {
            if Instant::now() >= deadline {
                break Err(format!("command timed out after {}", duration(timeout)).into());
            }
            if !alive() {
                break Err("context canceled".into());
            }
        }
        if !io {
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if ended.is_none() {
        let _ = group.kill();
        let _ = child.wait();
    }
    let (code, cut) = result?;
    let shared = env.get("AGENTPACK_SHARED_ENV");
    let masked = env.get("AGENTPACK_MASKED_ENV");
    let listed =
        |list: Option<&String>, key: &str| list.is_some_and(|s| s.split(',').any(|k| k == key));
    let secrets: Vec<_> = env
        .iter()
        .filter(|(k, v)| {
            !v.is_empty()
                && (listed(masked, k)
                    || (k.eq_ignore_ascii_case("GH_TOKEN") && listed(shared, "GH_TOKEN")))
        })
        .map(|(_, v)| v.as_str())
        .collect();
    let truncated = cut || all.truncated;
    Ok(
        json!({"exit_code":code,"output":all.text(&secrets),"stdout":out.text(&secrets),"stderr":err.text(&secrets),"truncated":truncated}),
    )
}

fn duration(time: Duration) -> String {
    let ms = time.as_millis();
    if ms < 1000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 && ms % 1000 != 0 {
        let decimal = format!("{:03}", ms % 1000);
        return format!("{}.{}s", ms / 1000, decimal.trim_end_matches('0'));
    }
    let seconds = time.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    }
}
