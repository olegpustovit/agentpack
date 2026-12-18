use super::super::{recording, Deserialize, Duration, Instant, Replay};
use super::integration_update::{accept, header, provider, response, seed, tunnel};
use super::{peer_http, serve};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ring::{aead, agreement, hkdf, rand::SystemRandom, signature};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufReader, Read};
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

const NAME: &str = "TestRustPushGoParity";
const AUTH: &[u8] = b"0123456789abcdef";

#[derive(Deserialize)]
struct Push {
    endpoint: String,
    message: Value,
    provider_headers: BTreeMap<String, String>,
}

fn check_signature(header: &str, public: &str) {
    let (token, key) = header
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(", k=")
        .unwrap();
    assert_eq!(key, public);
    let (claims, signed) = token.rsplit_once('.').unwrap();
    signature::UnparsedPublicKey::new(
        &signature::ECDSA_P256_SHA256_FIXED,
        B64.decode(public).unwrap(),
    )
    .verify(claims.as_bytes(), &B64.decode(signed).unwrap())
    .unwrap();
    let (_, claim) = claims.split_once('.').unwrap();
    let claim: Value = serde_json::from_slice(&B64.decode(claim).unwrap()).unwrap();
    assert_eq!(claim["aud"], "https://fcm.googleapis.com");
    assert_eq!(claim["sub"], "https://github.com/olegpustovit/agentpack");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(matches!(claim["exp"].as_u64(), Some(exp) if exp > now && exp <= now + 24*3600));
}

struct Length(usize);
impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand<const N: usize>(prk: &hkdf::Prk, label: &[&[u8]]) -> [u8; N] {
    let mut result = [0; N];
    prk.expand(label, Length(N))
        .unwrap()
        .fill(&mut result)
        .unwrap();
    result
}

fn decode(private: agreement::EphemeralPrivateKey, public: &[u8], packet: &mut [u8]) -> Value {
    assert!(packet.len() > 103);
    assert_eq!(packet[20], 65);
    let (head, ciphertext) = packet.split_at_mut(86);
    let sender = &head[21..];
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, sender);
    let ikm = agreement::agree_ephemeral(private, &peer, |secret| {
        expand::<32>(
            &hkdf::Salt::new(hkdf::HKDF_SHA256, AUTH).extract(secret),
            &[b"WebPush: info\0", public, sender],
        )
    })
    .unwrap();
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &head[..16]).extract(&ikm);
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(
            &aead::AES_128_GCM,
            &expand::<16>(&prk, &[b"Content-Encoding: aes128gcm\0"]),
        )
        .unwrap(),
    );
    let nonce =
        aead::Nonce::assume_unique_for_key(expand::<12>(&prk, &[b"Content-Encoding: nonce\0"]));
    let plain = key
        .open_in_place(nonce, aead::Aad::empty(), ciphertext)
        .unwrap();
    assert_eq!(plain.last(), Some(&2));
    serde_json::from_slice(&plain[..plain.len() - 1]).unwrap()
}

#[test]
fn recorded_integration_push() {
    let replay = Replay::new();
    let Some(()) = seed(&replay, false) else {
        return;
    };
    let want = recording::<Push>(NAME, "push.json").pop().unwrap();
    let key = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &SystemRandom::new())
        .unwrap();
    let public = key.compute_public_key().unwrap();
    let subscription = json!({"endpoint":want.endpoint,"keys":{"p256dh":B64.encode(public.as_ref()),"auth":B64.encode(AUTH)}}).to_string();
    let device = json!({"endpoint":want.endpoint}).to_string();
    let (tls, proxy, mut gateway) = provider(&replay);
    let (sent, received) = mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let upstream = scope.spawn(move || {
            let socket = accept(&proxy, Instant::now() + Duration::from_secs(1));
            let (_, _, stream) = tunnel(socket, &tls, &["fcm.googleapis.com:443"]);
            let mut reader = BufReader::new(stream);
            let (request, fields) = header(&mut reader);
            assert!(request.starts_with("POST /device "));
            let fields: BTreeMap<_, _> = fields
                .lines()
                .map(|line| {
                    let (name, value) = line.split_once(':').unwrap();
                    (name.to_ascii_lowercase(), value.trim().to_owned())
                })
                .collect();
            let length = fields["content-length"].parse::<usize>().unwrap();
            assert!(length <= 4096);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            sent.send((fields, body)).unwrap();
            response(reader.into_inner(), "201 Created", "");
        });
        gateway.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        let (gateway, address) = serve(gateway);
        let call = |method: &str, path: &str, role: &str, body: &str, status| {
            let reply = peer_http(method, path, json!({"Origin":"$ORIGIN","Cookie":format!("agentpack_session={role}"),"Content-Type":"application/json"}), body).request(address);
            assert_eq!(reply.status, status, "{method} {path}");
            reply.body
        };
        let key_response = || call("GET", "/api/push/key", "owner", "", 200);
        let keys: Value = serde_json::from_slice(&key_response()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&key_response()).unwrap(),
            keys
        );
        call(
            "POST",
            "/api/push/subscription",
            "owner",
            &subscription.replace("fcm.googleapis.com", "fcm.googleapis.com.test"),
            400,
        );
        call(
            "POST",
            "/api/push/subscription",
            "owner",
            &subscription,
            204,
        );
        call("POST", "/api/push/test", "member", &device, 404);
        call("POST", "/api/push/test", "owner", &device, 204);
        let (headers, mut body) = received.try_recv().unwrap();
        for (name, value) in want.provider_headers {
            assert_eq!(headers[&name], value);
        }
        check_signature(
            &headers["authorization"],
            keys["public_key"].as_str().unwrap(),
        );
        assert_eq!(decode(key, public.as_ref(), &mut body), want.message);
        call("DELETE", "/api/push/subscription", "member", &device, 204);
        call("DELETE", "/api/push/subscription", "owner", &device, 204);
        call("POST", "/api/push/test", "owner", &device, 404);
        upstream.join().unwrap();
        drop(gateway);
    });
    replay.check_budget(NAME);
}
