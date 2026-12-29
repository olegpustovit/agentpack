use super::pin::pin_home;
use super::tls::{certificates, header, tunnel};
use crate::{fs, Duration, Replay};
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const NAME: &str = "TestRustLibraryUpgradeGoParity";
const VERSION: &str = "1.2.3";
const NEXT: &str = "1.3.0";
const RELEASES: &str = "/olegpustovit/agentpack/releases/download/";

struct Assets {
    paths: BTreeMap<String, Vec<u8>>,
    installed: BTreeMap<String, (String, Vec<u8>)>,
    target: String,
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn pin(target: &str, name: &str, version: &str, digest: &str) -> Value {
    json!({"abi_major":1, "libraries":[{"name":name,"version":version,"sha256":{target:digest}}]})
}

impl Assets {
    fn new(replay: &Replay, include_agy: bool) -> Option<Self> {
        let target = super::pin::target().to_owned();
        let mut assets = Self {
            paths: BTreeMap::new(),
            installed: BTreeMap::new(),
            target,
        };
        let source = replay.root().join("artifacts");
        for name in if include_agy {
            &["db", "pm", "harness_agy"][..]
        } else {
            &["db", "pm"][..]
        } {
            let bytes = fs::read(pin_home(&source, name)?).unwrap();
            let hash = digest(&bytes);
            assets.publish(name, VERSION, VERSION, &hash, &bytes);
            assets.publish(name, NEXT, NEXT, &hash, &bytes);
            assets.installed.insert((*name).to_owned(), (hash, bytes));
        }
        Some(assets)
    }

    fn publish(&mut self, name: &str, release: &str, manifest: &str, hash: &str, bytes: &[u8]) {
        let component = name
            .strip_prefix("harness_")
            .map_or_else(|| name.to_owned(), |h| format!("harness%2F{h}"));
        let base = format!("{RELEASES}lib%2F{component}%2Fv{release}/");
        let asset = format!(
            "libap_{name}-{}{}",
            self.target.replace('/', "_"),
            std::env::consts::DLL_SUFFIX
        );
        self.paths.insert(
            format!("{base}release-manifest.json"),
            pin(&self.target, name, manifest, hash)
                .to_string()
                .into_bytes(),
        );
        let mut compressed = GzEncoder::new(Vec::new(), Compression::fast());
        compressed.write_all(bytes).unwrap();
        self.paths
            .insert(format!("{base}{asset}"), compressed.finish().unwrap());
    }

    fn assert_installed(&self, home: &Path, versions: &[(&str, &str)]) {
        let mut expected = json!({});
        for (name, version) in versions {
            let (digest, bytes) = &self.installed[*name];
            let manifest = pin(&self.target, name, version, digest);
            if *name == "pm" {
                expected["abi_major"] = manifest["abi_major"].clone();
                expected["libraries"] = manifest["libraries"].clone();
            } else {
                expected["pins"][name] = manifest;
            }
            let filename = format!("libap_{name}{}", std::env::consts::DLL_SUFFIX);
            assert_eq!(
                fs::read(
                    home.join("agentpack-libs")
                        .join(name)
                        .join(version)
                        .join(digest)
                        .join(filename)
                )
                .unwrap(),
                *bytes
            );
        }
        assert_eq!(lock(home), expected);
    }
}

fn lock(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("libs.lock")).unwrap()).unwrap()
}

struct Registry {
    ca: PathBuf,
    address: SocketAddr,
    direct: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Registry {
    fn new(replay: &Replay, paths: BTreeMap<String, Vec<u8>>) -> Self {
        let directory = replay.root().join("tls");
        fs::create_dir(&directory).unwrap();
        let tls = Arc::new(certificates(replay, &directory));
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let payloads = TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, direct) = (proxy.local_addr().unwrap(), payloads.local_addr().unwrap());
        proxy.set_nonblocking(true).unwrap();
        payloads.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let closed = stop.clone();
        let thread = std::thread::spawn(move || {
            while !closed.load(Ordering::Acquire) {
                for (listener, proxied) in [(&proxy, true), (&payloads, false)] {
                    match listener.accept() {
                        Ok((socket, _)) => serve_release(socket, &tls, &paths, proxied, direct),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
                        Err(error) => panic!("release fixture: {error}"),
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Self {
            ca: directory.join("ca.pem"),
            address,
            direct,
            stop,
            thread: Some(thread),
        }
    }

    fn command(&self, replay: &Replay, args: &[String]) -> Command {
        let mut command = replay.command();
        command
            .args(args)
            .env("SSL_CERT_FILE", &self.ca)
            .env(
                "HTTPS_PROXY",
                format!("http://parity:scratch@{}", self.address),
            )
            .env("NO_PROXY", self.direct.to_string())
            .env("no_proxy", "*");
        command
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let result = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

fn serve_release(
    socket: TcpStream,
    tls: &Arc<rustls::ServerConfig>,
    paths: &BTreeMap<String, Vec<u8>>,
    proxied: bool,
    direct: SocketAddr,
) {
    let mut stream = if proxied {
        let (_, headers, stream) = tunnel(socket, tls, &["github.com:443"]);
        assert!(headers.lines().any(
            |line| line.eq_ignore_ascii_case("proxy-authorization: basic cGFyaXR5OnNjcmF0Y2g=")
        ));
        stream
    } else {
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(900)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_millis(900)))
            .unwrap();
        let server = rustls::ServerConnection::new(tls.clone()).unwrap();
        rustls::StreamOwned::new(server, socket)
    };
    let (request, headers) = header(&mut BufReader::new(&mut stream));
    assert!(request.starts_with("GET "));
    assert!(!headers.lines().any(|line| {
        let name = line.split_once(':').unwrap().0;
        name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("proxy-authorization")
    }));
    let path = request.split_ascii_whitespace().nth(1).unwrap();
    let (status, response_headers, bytes) = match paths.get(path) {
        None => ("404 Not Found", String::new(), &[][..]),
        Some(bytes) if path.ends_with("release-manifest.json") => {
            ("200 OK", String::new(), bytes.as_slice())
        }
        Some(_) if proxied => {
            let credentials = if path.contains("%2Fv1.2.11/") {
                "fixture-user:fixture-password@"
            } else {
                ""
            };
            (
                "302 Found",
                format!("Location: https://{credentials}{direct}{path}\r\n"),
                &[][..],
            )
        }
        Some(bytes) => {
            assert!(headers.lines().any(|line| line
                .to_ascii_lowercase()
                .starts_with("accept-encoding:")
                && line.contains("gzip")));
            (
                "200 OK",
                "Content-Encoding: gzip\r\n".to_owned(),
                bytes.as_slice(),
            )
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\n{response_headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .unwrap();
    stream.write_all(bytes).unwrap();
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

#[test]
fn recorded_integration_library_upgrade() {
    let replay = Replay::new();
    let Some(mut assets) = Assets::new(&replay, true) else {
        return;
    };
    let server = Registry::new(&replay, std::mem::take(&mut assets.paths));
    for name in ["db", "pm", "db", "harness_agy"] {
        let output = server
            .command(
                &replay,
                &["lib".into(), "upgrade".into(), name.into(), VERSION.into()],
            )
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!(
                "Installed libap_{name} {VERSION} for new processes
"
            )
        );
        assert!(output.stderr.is_empty());
    }
    assets.assert_installed(
        &replay.home,
        &[("db", VERSION), ("pm", VERSION), ("harness_agy", VERSION)],
    );
    drop(server);
    replay.check_budget(NAME);
}

fn refusals(start: usize, end: usize) {
    let replay = Replay::new();
    let Some(mut assets) = Assets::new(&replay, false) else {
        return;
    };
    let (hash, db) = assets.installed["db"].clone();
    let bad = b"not a dynamic library";
    for (release, manifest, hash, bytes) in [
        ("1.2.4", "1.2.4", hash.clone(), &bad[..]),
        ("1.2.5", "1.2.5", digest(bad), &bad[..]),
        ("1.2.6", "1.2.7", hash.clone(), &db[..]),
        ("1.2.11", "1.2.11", hash.clone(), &db[..]),
    ] {
        assets.publish("db", release, manifest, &hash, bytes);
    }
    if start <= 9 && end > 9 {
        let oversized = vec![0; (32 << 20) + 1];
        assets.publish("db", "1.2.10", "1.2.10", &digest(&oversized), &oversized);
    }
    assets.paths.insert(
        format!("{RELEASES}lib%2Fdb%2Fv1.2.9/release-manifest.json"),
        vec![0; (64 << 10) + 1],
    );
    let _ = pin_home(&replay.home, "db").unwrap();
    let before = lock(&replay.home);
    let server = Registry::new(&replay, assets.paths);
    let failures = [
        ("1.2.4", "SHA-256 mismatch"),
        ("1.2.5", "ABI"),
        ("1.2.6", "manifest pins"),
        ("1.2.8", "404"),
        ("1.2.9", "exceeds 65536 bytes"),
        ("1.2.10", "exceeds 33554432 bytes"),
        ("../bad", "invalid db release version"),
    ];
    for (version, diagnostic) in &failures[start - 4..end - 4] {
        let output = server
            .command(
                &replay,
                &[
                    "lib".into(),
                    "upgrade".into(),
                    "db".into(),
                    (*version).into(),
                ],
            )
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(diagnostic));
        assert_eq!(lock(&replay.home), before);
    }
    if end == 11 {
        let out = server
            .command(
                &replay,
                &["lib".into(), "upgrade".into(), "db".into(), "1.2.11".into()],
            )
            .output()
            .unwrap();
        assert!(!out.status.success());
        let diagnostic = String::from_utf8_lossy(&out.stderr);
        assert!(diagnostic.contains("URL contains credentials"));
        assert!(!diagnostic.contains("fixture-password"));
        assert_eq!(lock(&replay.home), before);
    }
    drop(server);
    replay.check_budget(NAME);
}

#[test]
fn recorded_integration_library_upgrade_verification_failures() {
    refusals(4, 7);
}

#[test]
fn recorded_integration_library_upgrade_download_failures() {
    refusals(7, 9);
}

#[test]
fn recorded_integration_library_upgrade_oversize() {
    refusals(9, 10);
}

#[test]
fn recorded_integration_library_upgrade_invalid_urls() {
    refusals(10, 11);
}

#[test]
fn recorded_integration_library_upgrade_concurrent() {
    let replay = Replay::new();
    let Some(mut assets) = Assets::new(&replay, false) else {
        return;
    };
    let server = Registry::new(&replay, std::mem::take(&mut assets.paths));
    let output = std::thread::scope(|scope| {
        let run = |name: &str| {
            server
                .command(
                    &replay,
                    &["lib".into(), "upgrade".into(), name.into(), NEXT.into()],
                )
                .output()
                .unwrap()
        };
        let pm = scope.spawn(move || run("pm"));
        (run("db"), pm.join().unwrap())
    });
    for result in [output.0, output.1] {
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assets.assert_installed(&replay.home, &[("db", NEXT), ("pm", NEXT)]);
    let output = replay
        .command()
        .arg("verify-upgrade")
        .arg(&replay.home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("libap_pm") && stdout.contains("libap_db"));
    drop(server);
    replay.check_budget(NAME);
}
