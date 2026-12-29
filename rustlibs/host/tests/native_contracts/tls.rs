use crate::{fs, Replay};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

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

pub(super) fn provider(replay: &Replay) -> (Arc<rustls::ServerConfig>, TcpListener, Command) {
    let directory = replay.root().join("tls");
    fs::create_dir(&directory).unwrap();
    let tls = Arc::new(certificates(replay, &directory));
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_address = proxy.local_addr().unwrap();
    let mut command = replay.command();
    command
        .env("HTTPS_PROXY", format!("http://{proxy_address}"))
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("SSL_CERT_FILE", directory.join("ca.pem"));
    (tls, proxy, command)
}
