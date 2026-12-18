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
        return Err(invalid());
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
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled")?;
    exchange(pipe, path, "")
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
    let status: Status =
        serde_json::from_value(get("status").map_err(|_| (500, "Tailscale is unavailable"))?)
            .map_err(|_| (500, "Tailscale is not connected"))?;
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
