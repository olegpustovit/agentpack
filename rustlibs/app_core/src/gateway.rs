use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use ureq::http::Uri;

const LOCAL: &str = "Local gateway";
pub const ADDRESS_ERROR: &str = "Use the gateway's HTTPS address";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Gateway {
    origin: Box<str>,
    pub node_id: Box<str>,
    pub name: Box<str>,
}

impl Gateway {
    pub fn new(address: &str, node_id: &str, name: &str) -> Result<Self, &'static str> {
        Ok(Self {
            origin: origin(address.trim())?,
            node_id: node_id.into(),
            name: name.into(),
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Found through this machine's `ap`, so its port can change.
    pub fn is_local(&self) -> bool {
        &*self.name == LOCAL && self.origin.starts_with("http://127.0.0.1:")
    }
}

fn origin(address: &str) -> Result<Box<str>, &'static str> {
    if address.contains(['#', '?', '\\', '@', '%']) {
        return Err(ADDRESS_ERROR);
    }
    let uri = address.parse::<Uri>().map_err(|_| ADDRESS_ERROR)?;
    let authority = uri.authority().ok_or(ADDRESS_ERROR)?;
    let host = authority.host();
    let suffix = &authority.as_str()[host.len()..];
    if host.is_empty()
        || (!suffix.is_empty() && uri.port_u16().is_none_or(|port| port == 0))
        || uri.path() != "/"
    {
        return Err(ADDRESS_ERROR);
    }
    let ip = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>();
    match uri.scheme_str() {
        Some("https") => {}
        Some("http") if ip.is_ok_and(|ip| {
            ip.is_loopback() || matches!(ip, IpAddr::V4(ip) if (u32::from(ip) >> 22) == (u32::from(Ipv4Addr::new(100, 64, 0, 0)) >> 22))
        }) => {}
        _ => return Err(ADDRESS_ERROR),
    }
    Ok(address.trim_end_matches('/').into())
}

fn desktop_origin(output: &str) -> io::Result<Gateway> {
    let address = output.trim_matches(['\r', '\n']);
    let port = address
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse::<u16>().ok());
    if port.is_some_and(|port| port != 0 && address == format!("http://127.0.0.1:{port}")) {
        return Gateway::new(address, "", LOCAL).map_err(io::Error::other);
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "The gateway returned an invalid loopback address.",
    ))
}

pub fn local(ap: &Path) -> io::Result<Gateway> {
    let mut child = Command::new(ap)
        .args(["gateway", "desktop-url"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(io::Error::other("The gateway is stopped."));
            }
            // desktop-url writes a single bounded address and does not spawn descendants.
            let mut output = String::new();
            child
                .stdout
                .take()
                .unwrap()
                .take(128)
                .read_to_string(&mut output)?;
            return desktop_origin(&output);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::park_timeout(Duration::from_millis(10));
    }
}

pub fn config_dir() -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") {
        if let Some(root) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
        {
            return Ok(root.join("agentpack-app"));
        }
    }
    let home = std::env::home_dir().ok_or(io::ErrorKind::NotFound)?;
    if cfg!(target_vendor = "apple") {
        Ok(home.join("Library/Application Support/Agentpack"))
    } else {
        Ok(home.join(".config/agentpack-app"))
    }
}

pub fn load(config: &Path) -> io::Result<Vec<Gateway>> {
    let bytes = match fs::read(config.join("gateways.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut gateways: Vec<Gateway> = serde_json::from_slice(&bytes)?;
    for gateway in &mut gateways {
        gateway.origin = origin(&gateway.origin).map_err(io::Error::other)?;
    }
    Ok(gateways)
}

pub fn save(config: &Path, gateways: &[Gateway]) -> io::Result<()> {
    crate::disk::replace(
        &config.join("gateways.json"),
        &serde_json::to_vec(gateways)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_desktop_address_matches_swift_checks() {
        assert_eq!(
            desktop_origin(
                "http://127.0.0.1:7420
"
            )
            .unwrap()
            .origin(),
            "http://127.0.0.1:7420"
        );
        for invalid in [
            "http://127.0.0.1",
            "https://127.0.0.1:7420",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:7420/path",
            "http://127.0.0.1:7420?",
            "http://127.0.0.1:7420#test",
            "http://localhost:7420",
            "http://[::1]:7420",
            "http://user@127.0.0.1:7420",
            "http://127.0.0.1:7420@wrong.example/",
            "http://127.0.0.1:7420
extra output
",
            "http://127.0.0.1.example:7420",
        ] {
            assert!(desktop_origin(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn gateway_list_round_trips_and_revalidates_saved_addresses() {
        let config = std::env::temp_dir().join(format!("ap-gateways-{}", std::process::id()));
        assert!(load(&config).unwrap().is_empty());
        let gateway = Gateway::new("https://example.com/", "node-1", "Build Mac").unwrap();
        save(&config, std::slice::from_ref(&gateway)).unwrap();
        assert_eq!(load(&config).unwrap(), [gateway]);
        fs::write(
            config.join("gateways.json"),
            br#"[{"origin":"http://example.com","node_id":"","name":""}]"#,
        )
        .unwrap();
        assert!(load(&config).is_err());
        fs::remove_dir_all(config).unwrap();
    }

    #[test]
    fn gateway_address_policy() {
        for address in [
            "https://example.com",
            "http://127.54.0.1:7420",
            "http://[::1]",
            "http://100.64.0.0",
            "http://100.127.255.255",
        ] {
            assert_eq!(origin(address).unwrap().as_ref(), address);
        }
        for address in [
            "http://example.com",
            "http://localhost",
            "http://100.63.255.255",
            "http://100.128.0.0",
            "http://127.0.0.1.example",
            "https://user:pass@example.com",
            "https://example.com/authorize",
            "https://example.com:65536",
            "file:///etc/hosts",
            "about:blank",
            "javascript:void(0)",
        ] {
            assert_eq!(origin(address), Err(ADDRESS_ERROR), "{address}");
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn gateway_local_discovery_uses_the_cli_and_loopback_address() {
    use std::os::unix::fs::PermissionsExt;
    let directory = std::env::temp_dir().join(format!("ap-desktop-url-{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let binary = directory.join("ap");
    fs::write(&binary, r#"#!/bin/sh
test "$1" = gateway && test "$2" = desktop-url || exit 1
printf '%s\n' 'http://127.0.0.1:7420'
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(local(&binary).unwrap().origin(), "http://127.0.0.1:7420");
    fs::remove_dir_all(directory).unwrap();
}
