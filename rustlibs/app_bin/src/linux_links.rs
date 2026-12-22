use app_core::conversation::Wake;
use app_ui::Route;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::{fs::FileTypeExt, net::UnixDatagram};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const MAX_URL_BYTES: usize = 8192;

pub(super) enum Launch {
    Forwarded,
    Listen(UnixDatagram),
    Standalone,
}

pub(super) fn launch(url: Option<&str>) -> io::Result<Launch> {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    else {
        return Ok(Launch::Standalone);
    };
    claim(&runtime, url)
}

fn claim(runtime: &Path, url: Option<&str>) -> io::Result<Launch> {
    let path = runtime.join("agentpack-url.sock");
    // Serialize lookup and binding so parallel cold launches cannot replace each other's socket.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join("agentpack-url.lock"))?;
    lock.lock()?;
    let sender = UnixDatagram::unbound()?;
    match sender.connect(&path) {
        Ok(()) => {
            let Some(url) = url else {
                return Ok(Launch::Standalone);
            };
            if url.len() > MAX_URL_BYTES {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "Agentpack link is too long",
                ));
            }
            sender.set_write_timeout(Some(Duration::from_secs(1)))?;
            sender.send(url.as_bytes())?;
            return Ok(Launch::Forwarded);
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error)
            if error.kind() == ErrorKind::ConnectionRefused
                && fs::symlink_metadata(&path)?.file_type().is_socket() =>
        {
            fs::remove_file(&path)?
        }
        Err(error) => return Err(error),
    }
    UnixDatagram::bind(path).map(Launch::Listen)
}

pub(super) fn receive(socket: UnixDatagram, wake: Wake) -> io::Result<Receiver<Route>> {
    let (send, receive) = mpsc::sync_channel(8);
    std::thread::Builder::new()
        .name("app-links".into())
        .spawn(move || {
            let mut buffer = [0; MAX_URL_BYTES + 1];
            loop {
                let length = match socket.recv(&mut buffer) {
                    Ok(length) => length,
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => {
                        eprintln!("Agentpack: app link listener: {error}");
                        break;
                    }
                };
                if length <= MAX_URL_BYTES {
                    if let Some(route) = std::str::from_utf8(&buffer[..length])
                        .ok()
                        .and_then(super::desktop::deep_link)
                    {
                        if send.send(route).is_err() {
                            break;
                        }
                        wake();
                    }
                }
            }
        })?;
    Ok(receive)
}

#[test]
fn forwards_links_and_recovers_a_stale_socket() {
    let runtime = std::env::temp_dir().join(format!("ap-links-{}", std::process::id()));
    fs::create_dir_all(&runtime).unwrap();
    let Launch::Listen(socket) = claim(&runtime, None).unwrap() else {
        panic!("expected a listener");
    };
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let url = "agentpack://sessions/desk/one";
    assert!(matches!(
        claim(&runtime, Some(url)).unwrap(),
        Launch::Forwarded
    ));
    let mut message = [0; 128];
    let length = socket.recv(&mut message).unwrap();
    assert_eq!(&message[..length], url.as_bytes());
    drop(socket);
    assert!(matches!(
        claim(&runtime, Some(url)).unwrap(),
        Launch::Listen(_)
    ));
    fs::remove_dir_all(runtime).unwrap();
}
