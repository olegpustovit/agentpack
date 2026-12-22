use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::{gateway_db, peer_http, pin_home, serve, sql};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;

const NAME: &str = "TestRustUpdateGoParity";

#[derive(Deserialize)]
struct Update {
    metadata: String,
    metadata_path: String,
    installer_path: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    user: String,
    status: u16,
    response: Value,
}

pub(super) fn certificates(replay: &Replay, directory: &Path) -> rustls::ServerConfig {
    use rustls::pki_types::pem::PemObject;
    let openssl = |args: &[&str]| {
        let output = Command::new("/usr/bin/openssl")
            .env_clear()
            .envs(
                replay
                    .command()
                    .get_envs()
                    .filter_map(|(k, v)| v.map(|v| (k, v))),
            )
            .current_dir(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    fs::write(
        directory.join("cert.cnf"),
        concat!(
        "[req]\ndistinguished_name=subject\nprompt=no\n[subject]\nCN=Agentpack loopback fixture\n",
        "[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n",
        "[server]\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n",
        "extendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid\nsubjectAltName=DNS:api.github.com,DNS:github.com,DNS:codeload.github.com,DNS:api2.cursor.sh,DNS:fcm.googleapis.com,DNS:registry.modelcontextprotocol.io,IP:127.0.0.1\n"
    ),
    )
    .unwrap();
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-config",
        "cert.cnf",
        "-extensions",
        "ca",
        "-sha256",
        "-days",
        "1",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    ]);
    openssl(&[
        "req",
        "-new",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=Agentpack fixture provider",
        "-config",
        "cert.cnf",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
    ]);
    openssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-set_serial",
        "2",
        "-days",
        "1",
        "-extfile",
        "cert.cnf",
        "-extensions",
        "server",
        "-sha256",
        "-outform",
        "DER",
        "-out",
        "server.der",
    ]);
    let certificate = fs::read(directory.join("server.der")).unwrap().into();
    let key =
        rustls::pki_types::PrivateKeyDer::from_pem_file(directory.join("server.key")).unwrap();
    #[allow(deprecated)]
    rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap()
}

pub(super) fn header<R: BufRead>(reader: &mut R) -> (String, String) {
    let mut line = String::new();
    assert!(reader.read_line(&mut line).unwrap() > 0);
    let mut fields = String::new();
    loop {
        let mut next = String::new();
        assert!(reader.read_line(&mut next).unwrap() > 0);
        if next == "\r\n" {
            break;
        }
        fields.push_str(&next);
        assert!(fields.len() < 8192);
    }
    (line, fields)
}

pub(super) fn tunnel(
    mut socket: TcpStream,
    tls: &Arc<rustls::ServerConfig>,
    authorities: &[&str],
) -> (
    String,
    String,
    rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
) {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let (connect, headers) = header(&mut BufReader::new(&mut socket));
    let authority = connect.split_ascii_whitespace().nth(1).unwrap();
    assert!(connect.starts_with("CONNECT "));
    assert!(authorities.contains(&authority));
    socket
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .unwrap();
    let mut stream =
        rustls::StreamOwned::new(rustls::ServerConnection::new(tls.clone()).unwrap(), socket);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("loopback TLS handshake");
    (authority.to_owned(), headers, stream)
}

fn answer(
    socket: TcpStream,
    tls: &Arc<rustls::ServerConfig>,
    recording: &Update,
    events: &SyncSender<String>,
    release: &Receiver<()>,
) {
    let (authority, _, mut stream) = tunnel(socket, tls, &["api.github.com:443", "github.com:443"]);
    let (request, fields) = header(&mut BufReader::new(&mut stream));
    assert!(request.starts_with("GET "));
    let path = request.split_ascii_whitespace().nth(1).unwrap();
    events.send(path.to_owned()).unwrap();
    let (status, data) = if authority == "api.github.com:443" {
        assert_eq!(path, recording.metadata_path);
        assert!(fields
            .lines()
            .any(|field| field.eq_ignore_ascii_case("accept: application/vnd.github+json")));
        ("200 OK", recording.metadata.as_str())
    } else {
        assert_eq!(path, format!("{}sh", recording.installer_path));
        release.recv_timeout(Duration::from_secs(1)).unwrap();
        ("503 Service Unavailable", "")
    };
    response(stream, status, data);
}

pub(super) fn response(
    mut stream: rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    status: &str,
    data: &str,
) {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}", data.len()).unwrap();
    stream.conn.send_close_notify();
    stream.flush().unwrap();
}

fn call(address: SocketAddr, step: &Step) -> Value {
    let reply = peer_http(
        &step.method,
        &step.path,
        json!({"Origin":"$ORIGIN", "Cookie": format!("agentpack_session={}", step.user)}),
        "",
    )
    .request(address);
    assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
    if step.status == 200 {
        serde_json::from_slice(&reply.body).unwrap()
    } else {
        Value::Null
    }
}

pub(super) fn seed(replay: &Replay, sharing: bool) -> Option<()> {
    let library = pin_home(&replay.home, "db")?;
    let mut db = gateway_db(replay, &library);
    sql(
        &mut db,
        "INSERT INTO local_node(id,node_id) VALUES (1,'wp14-node') ON CONFLICT(id) DO UPDATE SET node_id=excluded.node_id",
    );
    if !sharing {
        sql(
            &mut db,
            r#"INSERT INTO node_settings(node_id,key,value) VALUES ('wp14-node','sharing','{"enabled":false}')"#,
        );
    }
    for role in ["owner", "member"] {
        let token: String = Sha256::digest(role.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        sql(&mut db, &format!("INSERT INTO users(email,role,incarnation) VALUES ('{role}@example.com','{role}','{role}'); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'{token}','{role}@example.com',1,9000000000000)"));
    }
    Some(())
}

pub(super) fn accept(proxy: &TcpListener, deadline: Instant) -> TcpStream {
    loop {
        match proxy.accept() {
            Ok((socket, _)) => return socket,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "provider request absent");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("provider: {error}"),
        }
    }
}

pub(super) fn provider(replay: &Replay) -> (Arc<rustls::ServerConfig>, TcpListener, Command) {
    let directory = replay.root().join("tls");
    fs::create_dir(&directory).unwrap();
    let tls = Arc::new(certificates(replay, &directory));
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_address = proxy.local_addr().unwrap();
    let mut gateway = replay.command();
    gateway
        .env("HTTPS_PROXY", format!("http://{proxy_address}"))
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("SSL_CERT_FILE", directory.join("ca.pem"))
        .env("TS_SOCKET", replay.root().join("no-tailscale"));
    (tls, proxy, gateway)
}

#[test]
fn recorded_integration_update() {
    let replay = Replay::new();
    let Some(()) = seed(&replay, false) else {
        return;
    };
    let want = recording::<Update>(NAME, "update.json").pop().unwrap();
    let (tls, proxy, mut gateway) = provider(&replay);
    let (send_event, event) = mpsc::sync_channel(3);
    let (allow, release) = mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let want = &want;
        let provider = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(1500);
            for _ in 0..2 {
                let socket = accept(&proxy, deadline);
                answer(socket, &tls, want, &send_event, &release);
            }
        });
        gateway.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        let (gateway, address) = serve(gateway);
        for step in &want.steps[..5] {
            assert_eq!(call(address, step), step.response);
        }
        assert_eq!(
            event.recv_timeout(Duration::from_millis(350)).unwrap(),
            want.metadata_path
        );
        assert_eq!(
            event.recv_timeout(Duration::from_millis(350)).unwrap(),
            format!("{}sh", want.installer_path)
        );
        assert_eq!(call(address, &want.steps[5]), want.steps[5].response);
        allow.send(()).unwrap();
        let final_step = &want.steps[6];
        let deadline = Instant::now() + Duration::from_millis(350);
        loop {
            let status = call(address, final_step);
            if status["state"] == "failed" {
                assert_eq!(status, final_step.response);
                break;
            }
            assert!(Instant::now() < deadline, "installer failure never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
        provider.join().unwrap();
        assert!(event.try_recv().is_err());
        drop(gateway);
    });
    replay.check_budget(NAME);
}

#[derive(Deserialize)]
struct Limits {
    probe: String,
    cursor_path: String,
    cursor_response: String,
    limits: Vec<Value>,
    samples: Vec<Value>,
}

#[test]
fn recorded_integration_limits() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};
    let name = "TestRustLimitsGoParity";
    let replay = Replay::new();
    let Some(()) = seed(&replay, false) else {
        return;
    };
    let want = recording::<Limits>(name, "limits.json").pop().unwrap();
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    for snapshot in &want.limits {
        let harness = snapshot["harness"].as_str().unwrap();
        let Some(_) = pin_home(&replay.home, &format!("harness_{harness}")) else {
            return;
        };
        if harness != "cursor" {
            let path = bin.join(harness);
            fs::write(&path, &want.probe).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let (tls, proxy, mut gateway) = provider(&replay);
    let hour = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        * 3600;
    std::thread::scope(|scope| {
        let path = &want.cursor_path;
        let data = &want.cursor_response;
        let upstream =
            scope.spawn(move || {
                let socket = accept(&proxy, Instant::now() + Duration::from_secs(1));
                let (_, _, mut stream) = tunnel(socket, &tls, &["api2.cursor.sh:443"]);
                let mut reader = BufReader::new(&mut stream);
                let (request, fields) = header(&mut reader);
                assert!(request.starts_with(&format!("POST {path} ")));
                assert!(fields.lines().any(|field| field
                    .eq_ignore_ascii_case("authorization: Bearer fixture-cursor-token")));
                let mut body = [0; 2];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(&body, b"{}");
                response(stream, "200 OK", data);
            });
        gateway
            .env("CURSOR_AUTH_TOKEN", "fixture-cursor-token")
            .env("PATH", &bin)
            .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        let (gateway, address) = serve(gateway);
        let refresh = Step {
            method: "POST".into(),
            path: "/api/limits/refresh?explicit=1".into(),
            user: "owner".into(),
            status: 200,
            response: Value::Null,
        };
        let mut actual = call(address, &refresh);
        for snapshot in actual["limits"].as_array_mut().unwrap() {
            snapshot.as_object_mut().unwrap().remove("observed_at");
        }
        let mut limits = want.limits;
        for snapshot in &mut limits {
            for window in snapshot["windows"].as_array_mut().unwrap() {
                for field in ["remaining_percent", "used_percent"] {
                    window[field] = json!(window[field].as_f64().unwrap());
                }
            }
        }
        assert_eq!(actual["limits"], json!(limits));
        let query = Step {
            method: "GET".into(),
            path: format!("/api/usage?from={hour}&to={}", hour + 7200),
            ..refresh
        };
        let mut usage = call(address, &query);
        let mut samples = want.samples;
        for sample in usage["samples"].as_array_mut().unwrap() {
            assert!(matches!(sample["hour"].as_u64(), Some(at) if at == hour || at == hour + 3600));
            sample["hour"] = Value::Null;
        }
        for sample in &mut samples {
            sample["hour"] = Value::Null;
            sample["used_percent"] = json!(sample["used_percent"].as_f64().unwrap());
        }
        assert_eq!(usage["samples"], json!(samples));
        upstream.join().unwrap();
        drop(gateway);
    });
    replay.check_budget(name);
}
