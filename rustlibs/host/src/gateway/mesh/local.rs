use super::*;
use std::io::{self, Write};
use std::net::IpAddr;

// The daemon speaks HTTP on a platform stream, never through an HTTP proxy.
fn exchange(mut stream: impl Read + Write, path: &str, auth: &str) -> io::Result<Value> {
    write!(stream,"GET /localapi/v0/{path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\n{auth}Connection: close\r\n\r\n")?;
    let mut bytes = Vec::new();
    stream.take((16 << 20) + 1).read_to_end(&mut bytes)?;
    let invalid = || io::Error::other("invalid Tailscale LocalAPI response");
    if bytes.len() > 16 << 20 {
        return Err(invalid());
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(offset) = response.parse(&bytes).map_err(|_| invalid())? else {
        return Err(invalid());
    };
    if response.code != Some(200) {
        return Err(io::Error::other(format!(
            "Tailscale LocalAPI returned HTTP {}",
            response.code.ok_or_else(invalid)?
        )));
    }
    let body = &bytes[offset..];
    if response.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding") && h.value.eq_ignore_ascii_case(b"chunked")
    }) {
        Ok(serde_json::from_reader(chunked_transfer::Decoder::new(
            body,
        ))?)
    } else {
        Ok(serde_json::from_slice(body)?)
    }
}

#[cfg(target_os = "macos")]
fn app() -> Option<(u16, String)> {
    use std::{fs, process::Command};
    if let Ok(link) = fs::read_link("/Library/Tailscale/ipnport") {
        if let Ok(port) = link.to_string_lossy().parse::<u16>() {
            if let Ok(token) =
                fs::read_to_string(format!("/Library/Tailscale/sameuserproof-{port}"))
            {
                if !token.trim().is_empty() {
                    return Some((port, token.trim().to_owned()));
                }
            }
        }
    }
    // The App Store extension unlinks its proof file while keeping the descriptor open.
    let output = Command::new("/usr/sbin/lsof")
        .args([
            "-n",
            "-a",
            &format!("-u{}", unsafe { libc::getuid() }),
            "-c",
            "IPNExtension",
            "-F",
        ])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| {
            let (_, proof) = line.split_once(".tailscale.ipn.macos/sameuserproof-")?;
            let (port, token) = proof.split_once('-')?;
            Some((port.parse().ok()?, token.to_owned()))
        })
}

#[cfg(unix)]
pub(super) fn get(path: &str) -> io::Result<Value> {
    let timeout = Duration::from_secs(if path == "serve-config" { 1 } else { 3 });
    let socket = std::env::var_os("TS_SOCKET");
    if socket.is_none() && std::env::var_os("AGENTPACK_TEST_HOME").is_some() {
        return Err(io::ErrorKind::NotFound.into());
    }
    #[cfg(target_os = "macos")]
    if socket.is_none() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        if let Some((port, token)) = app() {
            if let Ok(stream) =
                std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), timeout)
            {
                stream.set_read_timeout(Some(timeout))?;
                stream.set_write_timeout(Some(timeout))?;
                let credentials = STANDARD.encode(format!(":{token}"));
                return exchange(
                    stream,
                    path,
                    &format!("Authorization: Basic {credentials}\r\n"),
                );
            }
        }
    }
    let default = if cfg!(target_os = "macos") {
        "/var/run/tailscaled.socket"
    } else {
        "/var/run/tailscale/tailscaled.sock"
    };
    let stream = std::os::unix::net::UnixStream::connect(socket.unwrap_or_else(|| default.into()))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    exchange(stream, path, "")
}

#[cfg(windows)]
pub(super) fn get(path: &str) -> io::Result<Value> {
    if std::env::var_os("AGENTPACK_TEST_HOME").is_some() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let name =
        std::ffi::OsStr::new(r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled");
    exchange(open_pipe(name)?, path, "")
}

#[cfg(windows)]
fn open_pipe(name: &std::ffi::OsStr) -> io::Result<std::fs::File> {
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
    use windows_sys::Win32::{
        Foundation::ERROR_PIPE_BUSY, Storage::FileSystem::SECURITY_IDENTIFICATION,
        System::Pipes::WaitNamedPipeW,
    };

    let mut options = std::fs::OpenOptions::new();
    // Tailscale checks the client's token to authorize LocalAPI requests.
    options
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION);
    let deadline = Instant::now() + Duration::from_secs(3);
    let wide: Vec<u16> = name.encode_wide().chain([0]).collect();
    loop {
        match options.open(name) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                if unsafe { WaitNamedPipeW(wide.as_ptr(), remaining.as_millis().max(1) as u32) }
                    == 0
                {
                    return Err(io::Error::last_os_error());
                }
                // A competing client can take the available instance before open().
            }
            result => return result,
        }
    }
}

#[derive(Default, Clone, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(in crate::gateway) struct Peer {
    #[serde(rename = "ID")]
    pub id: String,
    pub host_name: String,
    #[serde(rename = "DNSName")]
    pub dns_name: String,
    #[serde(rename = "OS")]
    pub os: String,
    #[serde(rename = "UserID")]
    pub user: u64,
    pub tags: Option<Vec<String>>,
    pub online: bool,
    #[serde(rename = "TailscaleIPs")]
    pub ips: Option<Vec<IpAddr>>,
    pub relay: String,
    pub cur_addr: String,
    pub last_seen: Option<String>,
}
impl Peer {
    pub(super) fn short_dns_name(&self) -> &str {
        self.dns_name.split('.').next().unwrap_or_default()
    }

    pub(super) fn display_name(&self) -> &str {
        let dns = self.short_dns_name();
        if dns.is_empty() {
            &self.host_name
        } else {
            dns
        }
    }

    pub(super) fn allows(&self, peer: &Peer, sharing: &Sharing) -> bool {
        let tags = peer.tags.as_deref().unwrap_or_default();
        sharing.enabled
            && !peer.id.is_empty()
            && (sharing.allow.contains(&peer.id)
                || tags.iter().any(|t| sharing.allow.contains(t))
                || (self.user != 0
                    && self.user == peer.user
                    && tags.is_empty()
                    && self.tags.as_ref().is_none_or(Vec::is_empty)))
    }
    pub fn address(&self) -> Option<SocketAddr> {
        self.ips.as_ref()?.iter().find_map(|ip| {
            let valid = match ip {
                IpAddr::V4(v) => matches!(v.octets(), [100, 64..=127, _, _]),
                IpAddr::V6(v) => v.to_bits() >> 80 == 0xfd7a115ca1e0,
            };
            valid.then_some(SocketAddr::new(*ip, 7421))
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(in crate::gateway) struct Status {
    backend_state: String,
    #[serde(rename = "Self")]
    pub me: Peer,
    #[serde(rename = "Peer", default)]
    peers: Option<HashMap<String, Option<Peer>>>,
    #[serde(default)]
    pub user: Value,
}
impl Status {
    pub(super) fn target(&self, sharing: &Sharing, id: &str) -> Option<SocketAddr> {
        self.peers()
            .find(|p| p.id == id && p.online && self.me.allows(p, sharing))
            .and_then(Peer::address)
            .map(endpoint)
    }
    pub fn peers(&self) -> impl Iterator<Item = &Peer> {
        self.peers.iter().flat_map(|map| map.values().flatten())
    }
}

pub(super) fn snapshot() -> Result<Status, Failure> {
    snapshot_reporting(|_| {})
}

pub(super) fn snapshot_reporting(report: impl FnOnce(&io::Error)) -> Result<Status, Failure> {
    let value = get("status").map_err(|error| {
        report(&error);
        (500, "Tailscale is unavailable")
    })?;
    let status: Status =
        serde_json::from_value(value).map_err(|_| (500, "Tailscale is not connected"))?;
    if status.backend_state != "Running" || status.me.id.is_empty() {
        return Err((500, "Tailscale is not connected"));
    }
    Ok(status)
}

pub(super) fn whois(ip: IpAddr) -> Result<Peer, Failure> {
    let refused = (403, "peer identity unavailable");
    let reply = get(&format!(
        "whois?addr={}",
        ip.to_string().replace(':', "%3A")
    ))
    .map_err(|_| refused)?;
    identity(ip, &reply)
}

fn identity(ip: IpAddr, reply: &Value) -> Result<Peer, Failure> {
    let refused = (403, "peer identity unavailable");
    let node = &reply["Node"];
    if !node["Addresses"].as_array().is_some_and(|addresses| {
        addresses.iter().any(|value| {
            value
                .as_str()
                .and_then(|v| v.parse::<ipnet::IpNet>().ok())
                .is_some_and(|net| net.addr() == ip && net.prefix_len() == net.max_prefix_len())
        })
    }) {
        return Err((403, "peer is not allowed"));
    }
    let id = node["StableID"].as_str().ok_or(refused)?;
    // WhoIs Node.ID is numeric. Only StableID can confer mesh authority.
    Ok(Peer {
        id: id.into(),
        user: node["User"].as_u64().unwrap_or_default(),
        tags: serde_json::from_value(node["Tags"].clone()).map_err(|_| refused)?,
        ..Peer::default()
    })
}

#[test]
fn policy_requires_an_exact_address_and_an_allowed_stable_identity() {
    let mut reply =
        json!({"Node":{"StableID":"build", "User":7, "Addresses":["fd7a:115c:a1e0::3/64"]}});
    let ip = "fd7a:115c:a1e0::3".parse().unwrap();
    assert!(identity(ip, &reply).is_err());
    reply["Node"]["Addresses"][0] = json!("fd7a:115c:a1e0::3/128");
    let me = Peer {
        user: 7,
        ..Peer::default()
    };
    let mut config = Sharing::default();
    let mut peer = identity(ip, &reply).unwrap();
    assert!(me.allows(&peer, &config));
    peer.tags = Some(vec!["tag:builder".into()]);
    assert!(!me.allows(&peer, &config));
    for id in ["tag:builder", "build"] {
        config.allow = vec![id.into()];
        assert!(me.allows(&peer, &config));
    }
    config.enabled = false;
    assert!(!me.allows(&peer, &config));
    peer.ips = Some(vec!["127.0.0.1".parse().unwrap(), ip]);
    assert_eq!(peer.address(), Some(SocketAddr::new(ip, 7421)));
}

#[cfg(all(test, windows))]
#[test]
fn localapi_waits_for_a_busy_named_pipe() {
    use std::{
        ffi::OsStr,
        fs::{File, OpenOptions},
        io::{BufRead, BufReader},
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle},
        },
        ptr::{null, null_mut},
        thread,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, SetNamedPipeHandleState,
            PIPE_NOWAIT, PIPE_WAIT,
        },
    };

    let unique = tempfile::tempdir().unwrap();
    let name = format!(
        r"\\.\pipe\ap-localapi-{}",
        unique.path().file_name().unwrap().to_string_lossy()
    );
    let wide: Vec<u16> = OsStr::new(&name).encode_wide().chain([0]).collect();
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_NOWAIT,
            1,
            4096,
            4096,
            0,
            null(),
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let mut server = unsafe { File::from_raw_handle(handle) };
    let open = || OpenOptions::new().read(true).write(true).open(&name);
    let occupied = open().unwrap();
    assert_eq!(
        open().unwrap_err().raw_os_error(),
        Some(ERROR_PIPE_BUSY as i32)
    );

    let serve = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        let handle = server.as_raw_handle();
        assert_ne!(unsafe { DisconnectNamedPipe(handle) }, 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let connected = unsafe { ConnectNamedPipe(handle, null_mut()) };
            if connected == 0
                && io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "LocalAPI client did not reopen the pipe"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(
            unsafe { SetNamedPipeHandleState(handle, &PIPE_WAIT, null(), null()) },
            0
        );
        let mut reader = BufReader::new(&mut server);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /localapi/v0/status HTTP/"));
        while line != "\r\n" {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        }
        server
            .write_all(
                b"HTTP/1.0 200 OK\r\nContent-Length: 26\r\n\r\n{\"BackendState\":\"Running\"}",
            )
            .unwrap();
        server.sync_all().unwrap();
    });
    let response = open_pipe(OsStr::new(&name)).and_then(|pipe| exchange(pipe, "status", ""));
    drop(occupied);
    serve.join().unwrap();
    assert_eq!(response.unwrap()["BackendState"], "Running");
}
