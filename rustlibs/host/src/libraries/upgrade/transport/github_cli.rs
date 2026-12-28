use std::io::{self, PipeReader, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const REPO: &str = "github.com/olegpustovit/autocode";
const DIAGNOSTIC_LIMIT: usize = 4096;

pub(super) fn fetch(
    mut gh: Command,
    tag: &str,
    name: &str,
    limit: usize,
    budget: Duration,
) -> Result<Vec<u8>, String> {
    gh.args([
        "release",
        "download",
        tag,
        "--repo",
        REPO,
        "--pattern",
        name,
        "--output",
        "-",
    ])
    .env("GH_PROMPT_DISABLED", "1")
    .env("GH_NO_UPDATE_NOTIFIER", "1")
    .env("GH_TELEMETRY", "false")
    .env_remove("GH_DEBUG")
    .env_remove("DEBUG")
    .env_remove("GH_FORCE_TTY")
    .stdin(Stdio::null());

    let failure = |detail| format!("download native release asset {name}: {detail}");
    let deadline = Instant::now() + budget;
    let (mut stdout, mut stderr, mut child) = start(gh).map_err(|error| {
        failure(if error.kind() == io::ErrorKind::NotFound {
            "install the GitHub CLI (gh) and sign in with gh auth login"
        } else {
            "could not start GitHub CLI"
        })
    })?;
    let mut bytes = Vec::new();
    let mut diagnostic = Vec::new();
    let result = (|| {
        while Instant::now() < deadline {
            let out = read_available(&mut stdout, &mut bytes, limit)
                .map_err(|_| failure("could not read GitHub CLI output"))?;
            if bytes.len() > limit {
                return Err(format!("native release asset exceeds {limit} bytes"));
            }
            let err = read_available(&mut stderr, &mut diagnostic, DIAGNOSTIC_LIMIT)
                .map_err(|_| failure("could not read GitHub CLI output"))?;
            if diagnostic.len() > DIAGNOSTIC_LIMIT {
                return Err(failure(
                    "GitHub CLI diagnostic output exceeded capture limit",
                ));
            }
            // Hold the leader's PID until both pipes close so we can stop its group on timeout.
            if out == Some(0) && err == Some(0) {
                if let Some(status) = child
                    .try_wait()
                    .map_err(|_| failure("could not wait for GitHub CLI"))?
                {
                    return Ok(status);
                }
            }
            if out.unwrap_or(0) == 0 && err.unwrap_or(0) == 0 {
                std::thread::sleep(
                    Duration::from_millis(5)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
        }
        Err(failure("timed out"))
    })();
    let status = result.inspect_err(|_| {
        #[cfg(unix)]
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(child.id() as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
        let _ = child.kill();
        let _ = child.wait();
    })?;
    if status.success() {
        return Ok(bytes);
    }
    // Keep the previous missing-release/asset error without forwarding any subprocess text.
    let message = diagnostic.trim_ascii();
    Err(failure(
        if message == b"release not found"
            || message == b"no assets match the file pattern"
            || message.starts_with(b"HTTP 404:")
        {
            "HTTP 404"
        } else {
            "GitHub CLI failed (check gh auth status and repository access)"
        },
    ))
}

fn start(mut command: Command) -> io::Result<(PipeReader, PipeReader, Child)> {
    let (stdout, out) = io::pipe()?;
    let (stderr, err) = io::pipe()?;
    #[cfg(unix)]
    {
        use rustix::fs::{fcntl_setfl, OFlags};
        use std::os::unix::process::CommandExt;
        fcntl_setfl(&stdout, OFlags::NONBLOCK)?;
        fcntl_setfl(&stderr, OFlags::NONBLOCK)?;
        command.process_group(0);
    }
    let child = command.stdout(out).stderr(err).spawn()?;
    Ok((stdout, stderr, child))
}

fn read_available(
    pipe: &mut PipeReader,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> io::Result<Option<usize>> {
    let mut buffer = [0; 8192];
    let count = buffer.len().min(limit + 1 - bytes.len());
    #[cfg(windows)]
    let count = {
        use std::{os::windows::io::AsRawHandle, ptr::null_mut};
        use windows_sys::Win32::{Foundation::ERROR_BROKEN_PIPE, System::Pipes::PeekNamedPipe};

        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                Ok(Some(0))
            } else {
                Err(error)
            };
        }
        if available == 0 {
            return Ok(None);
        }
        count.min(available as usize)
    };
    match pipe.read(&mut buffer[..count]) {
        Ok(read) => {
            bytes.extend_from_slice(&buffer[..read]);
            Ok(Some(read))
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::libraries::upgrade::{LIBRARY_LIMIT, MANIFEST_LIMIT};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    const TAG: &str = "lib/harness/jcode/v1.2.3-beta.1+build";

    fn fake_gh(directory: &Path) -> Command {
        let script = directory.join("gh");
        fs::write(&script, r#"#!/bin/sh
set -eu
[ "$#" = 9 ]
[ "$1 $2 $3 $4 $5 $6 $7 $8 $9" = "release download lib/harness/jcode/v1.2.3-beta.1+build --repo github.com/olegpustovit/autocode --pattern $FAKE_ASSET --output -" ]
[ "$GH_PROMPT_DISABLED:$GH_NO_UPDATE_NOTIFIER:$GH_TELEMETRY" = 1:1:false ]
for variable in GH_DEBUG DEBUG GH_FORCE_TTY; do
  if /usr/bin/printenv "$variable" >/dev/null; then exit 90; fi
done
if IFS= read -r line; then exit 91; fi
printf '%s' "$$" > "$FAKE_PID"
case "$FAKE_MODE" in
  output) /usr/bin/head -c "$FAKE_AMOUNT" /dev/zero ;;
  overflow) /usr/bin/head -c "$FAKE_AMOUNT" /dev/zero; exec /bin/sleep 30 ;;
  timeout) exec /bin/sleep 30 ;;
  missing) printf '%s' 'release not found' >&2; exit 1 ;;
  failure) printf '%s' "$GH_TOKEN"; printf '%s' "$GH_TOKEN" >&2; exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = Command::new(script);
        command
            .env("FAKE_PID", directory.join("pid"))
            .env("GH_DEBUG", "api")
            .env("DEBUG", "1")
            .env("GH_FORCE_TTY", "100")
            .env("GH_TOKEN", "synthetic-test-secret");
        command
    }

    fn assert_reaped(directory: &Path) {
        let pid = fs::read_to_string(directory.join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }

    #[test]
    fn exact_jcode_assets_and_size_limits() {
        let directory = tempfile::tempdir().unwrap();
        for (asset, limit) in [
            ("release-manifest.json", MANIFEST_LIMIT),
            ("libap_harness_jcode-darwin_arm64.dylib", LIBRARY_LIMIT),
        ] {
            for (mode, amount) in [("output", limit), ("overflow", limit + 1)] {
                let mut gh = fake_gh(directory.path());
                gh.env("FAKE_MODE", mode)
                    .env("FAKE_ASSET", asset)
                    .env("FAKE_AMOUNT", amount.to_string());
                let result = fetch(gh, TAG, asset, limit, Duration::from_secs(3));
                if mode == "output" {
                    let bytes = result.unwrap();
                    assert_eq!(bytes.len(), limit);
                    assert!(bytes.iter().all(|byte| *byte == 0));
                } else {
                    assert_eq!(
                        result.unwrap_err(),
                        format!("native release asset exceeds {limit} bytes")
                    );
                }
                assert_reaped(directory.path());
            }
        }
    }

    #[test]
    fn jcode_download_failure_is_bounded_and_sanitized() {
        let directory = tempfile::tempdir().unwrap();
        let asset = "release-manifest.json";
        for (mode, expected, budget) in [
            (
                "failure",
                "GitHub CLI failed (check gh auth status and repository access)",
                Duration::from_secs(1),
            ),
            ("missing", "HTTP 404", Duration::from_secs(1)),
            ("timeout", "timed out", Duration::from_millis(150)),
        ] {
            let mut gh = fake_gh(directory.path());
            gh.env("FAKE_MODE", mode).env("FAKE_ASSET", asset);
            let start = Instant::now();
            assert_eq!(
                fetch(gh, TAG, asset, MANIFEST_LIMIT, budget).unwrap_err(),
                format!("download native release asset {asset}: {expected}")
            );
            assert!(start.elapsed() < budget + Duration::from_secs(1));
            assert_reaped(directory.path());
        }
    }
}
