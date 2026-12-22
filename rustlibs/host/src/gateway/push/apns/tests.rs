use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;

const PUBLIC: &str = "apns:KEY1234567:TEAM123456:space.microapps.agentpack";

fn fixture_key() -> (String, Vec<u8>) {
    let rng = SystemRandom::new();
    let der = signature::EcdsaKeyPair::generate_pkcs8(SIGNING, &rng).unwrap();
    let pair = signature::EcdsaKeyPair::from_pkcs8(SIGNING, der.as_ref(), &rng).unwrap();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    (pem, pair.public_key().as_ref().to_vec())
}

fn fixture_subscription(private: String) -> Subscription {
    Subscription {
        endpoint: format!("apns:development:{}", "ab".repeat(32)),
        keys: Keys {
            p256dh: String::new(),
            auth: String::new(),
        },
        node: "local".into(),
        public: PUBLIC.into(),
        private: Zeroizing::new(private),
        created_at: 1,
        event_mask: 3,
    }
}

#[test]
fn apns_endpoint_validation() {
    let hex = "ab".repeat(32);
    assert_eq!(
        endpoint(&format!("apns:production:{hex}")),
        Some(("https://api.push.apple.com", hex.as_str()))
    );
    assert_eq!(
        endpoint(&format!("apns:development:{hex}")),
        Some(("https://api.sandbox.push.apple.com", hex.as_str()))
    );
    for input in [
        format!("apns:sandbox:{hex}"),
        format!("apns:development:{}", hex.to_uppercase()),
        format!("apns:production:{}", "a".repeat(62)),
        format!("apns:production:{}", "c".repeat(202)),
        format!("apns:production:{hex}?x=1"),
        format!("apns:production:{hex}:abc"),
        "https://example.com".into(),
    ] {
        assert!(endpoint(&input).is_none());
    }
}

#[test]
fn apns_jwt_verifies_and_reuses_provider_token() {
    let (pem, public) = fixture_key();
    let sub = fixture_subscription(pem);
    let now = 100_000;
    let token = authorization(&sub, "KEY1234567", "TEAM123456", now).unwrap();
    let (signed, sig) = token.rsplit_once('.').unwrap();
    let (header, claims) = signed.split_once('.').unwrap();
    let decode = |value| serde_json::from_slice::<Value>(&B64.decode(value).unwrap()).unwrap();
    assert_eq!(decode(header), json!({"alg":"ES256","kid":"KEY1234567"}));
    assert_eq!(decode(claims), json!({"iss":"TEAM123456","iat":now}));
    let key = signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, public);
    key.verify(signed.as_bytes(), &B64.decode(sig).unwrap())
        .unwrap();
    assert!(
        authorization(&sub, "KEY1234567", "TEAM123456", now + CACHE_SECONDS - 1)
            .unwrap()
            .as_str()
            == token.as_str()
    );
    assert!(
        authorization(&sub, "KEY1234567", "TEAM123456", now + CACHE_SECONDS)
            .unwrap()
            .as_str()
            != token.as_str()
    );
}

// The fixed HPACK response blocks keep this loopback HTTP/2 fixture independent of server crates.
fn fake(
    responses: &[(u16, &'static str)],
) -> (
    String,
    std::thread::JoinHandle<Vec<Value>>,
    mpsc::Sender<()>,
) {
    fn frame(socket: &mut TcpStream, kind: u8, flags: u8, stream: [u8; 4], bytes: &[u8]) {
        let len = (bytes.len() as u32).to_be_bytes();
        socket
            .write_all(&[&len[1..], &[kind, flags], &stream].concat())
            .unwrap();
        socket.write_all(bytes).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/3/device/test-token",
        listener.local_addr().unwrap()
    );
    let responses = responses.to_vec();
    let (release, response_read) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut preface = [0; 24];
        socket.read_exact(&mut preface).unwrap();
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        frame(&mut socket, 4, 0, [0; 4], &[]);
        let mut received = Vec::new();
        for (status, reason) in responses {
            let mut body = Vec::new();
            let stream = loop {
                let mut header = [0; 9];
                socket.read_exact(&mut header).unwrap();
                let len = u32::from_be_bytes([0, header[0], header[1], header[2]]) as usize;
                let mut payload = vec![0; len];
                socket.read_exact(&mut payload).unwrap();
                match (header[3], header[4]) {
                    (4, 0) => frame(&mut socket, 4, 1, [0; 4], &[]),
                    (0, flags) => {
                        body.extend(payload);
                        if flags & 1 != 0 {
                            break header[5..9].try_into().unwrap();
                        }
                    }
                    _ => (),
                }
            };
            received.push(serde_json::from_slice(&body).unwrap());
            let header = [vec![0x08, 3], status.to_string().into_bytes()].concat();
            frame(
                &mut socket,
                1,
                if reason.is_empty() { 5 } else { 4 },
                stream,
                &header,
            );
            if !reason.is_empty() {
                let bytes = json!({"reason":reason}).to_string();
                frame(&mut socket, 0, 1, stream, bytes.as_bytes());
            }
        }
        // Keep the connection open until the client has read the final frame.
        let _ = response_read.recv_timeout(Duration::from_secs(2));
        received
    });
    (url, server, release)
}

#[test]
fn apns_http2_retries_expired_provider_token_once() {
    let sub = fixture_subscription(fixture_key().0);
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (url, server, release) =
        fake(&[(403, "ExpiredProviderToken"), (403, "InvalidProviderToken")]);
    let message = json!({"title":"Agent", "body":"Finished", "tag":"session:session-a", "url":"/agents/t/a", "session":"session-a"});
    assert_eq!(
        send_at(&sub, &message, &client().build().unwrap(), &url).unwrap_err(),
        "APNs returned HTTP 403"
    );
    drop(release);
    let received = server.join().unwrap();
    assert_eq!(received, vec![payload(&message); 2]);
    assert_eq!(received[0]["url"], "agentpack://agents/t/a");
}

#[test]
fn apns_http2_unregistered_removes_subscription() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(std::path::Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(fixture.path(), &lib).unwrap();
    let local = usage::local(&mut db).unwrap();
    let sub = fixture_subscription(fixture_key().0);
    execute(&mut db, DB_EXEC, &[b"INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','fixture');
        INSERT INTO sessions(id,node_id,directory,harness,transport,conversation_state,last_seq)
        VALUES ('session-a',(SELECT node_id FROM local_node),'/work/api','claude','acp','working',1)"]).unwrap();
    execute(
        &mut db,
        DB_EXEC,
        &[
            b"INSERT INTO push_keys(public_key,private_key,created_at) VALUES (?,?,1)",
            &text_param(PUBLIC),
            &text_param(&sub.private),
        ],
    )
    .unwrap();
    execute(&mut db, DB_EXEC, &[b"INSERT INTO push_subscriptions(endpoint,email,created_node,created_at) VALUES (?,'owner@example.com',?,1)", &text_param(&sub.endpoint), &text_param(&local)]).unwrap();
    let vapid = public_key(&mut db).unwrap();
    assert!(!vapid.starts_with("apns:"));
    assert_eq!(public_key(&mut db).unwrap(), vapid);
    let mut watch = Watch::default();
    let stop = AtomicBool::new(false);
    watch
        .pass(&mut db, &stop, |_, _| panic!("initial snapshot notified"))
        .unwrap();
    execute(
        &mut db,
        DB_EXEC,
        &[b"UPDATE sessions SET conversation_state='idle',last_seq=2 WHERE id='session-a'"],
    )
    .unwrap();
    let (url, server, release) = fake(&[(410, "")]);
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = client().build().unwrap();
    watch
        .pass(&mut db, &stop, |sub, message| {
            send_at(sub, message, &client, &url)
        })
        .unwrap();
    assert_eq!(
        integer_query(&mut db, b"SELECT count(*) FROM push_subscriptions", &[]).unwrap(),
        Some(0)
    );
    let expected = json!({"aps":{"alert":{"title":"api","body":"Claude Code\nFinished · ready for review"},"sound":"default","thread-id":"session-a"},"url":"agentpack://sessions/local/session-a"});
    drop(release);
    assert_eq!(server.join().unwrap(), [expected]);
}
