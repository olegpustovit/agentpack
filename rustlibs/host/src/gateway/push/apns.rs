use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ring::{rand::SystemRandom, signature};
use rustls::pki_types::{pem::PemObject, PrivatePkcs8KeyDer};
use std::sync::{LazyLock, Mutex};
use zeroize::{Zeroize, Zeroizing};

const SIGNING: &signature::EcdsaSigningAlgorithm = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
const CACHE_SECONDS: i64 = 40 * 60;
const KEY_LIMIT: u64 = 8192;
static JWT: Mutex<Option<CachedJwt>> = Mutex::new(None);
static APNS: LazyLock<Result<reqwest::blocking::Client, reqwest::Error>> =
    LazyLock::new(|| client().https_only(true).build());

pub(super) fn endpoint(value: &str) -> Option<(&'static str, &str)> {
    let (environment, token) = value.strip_prefix("apns:")?.split_once(':')?;
    let host = match environment {
        "production" => "https://api.push.apple.com",
        "development" => "https://api.sandbox.push.apple.com",
        _ => return None,
    };
    ((64..=200).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some((host, token))
}

fn key_parts(public: &str) -> Option<(&str, &str, &str)> {
    let (id, rest) = public.strip_prefix("apns:")?.split_once(':')?;
    let (team, topic) = rest.split_once(':')?;
    let valid_id = |id: &str| {
        id.len() == 10
            && id
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    };
    (valid_id(id)
        && valid_id(team)
        && !topic.is_empty()
        && topic.len() <= 255
        && topic.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }))
    .then_some((id, team, topic))
}

fn key(pem: &str, rng: &SystemRandom) -> Result<signature::EcdsaKeyPair, &'static str> {
    const INVALID: &str = "APNs key must be a PKCS#8 P-256 private key in PEM format";
    let mut der = PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes()).map_err(|_| INVALID)?;
    let result = signature::EcdsaKeyPair::from_pkcs8(SIGNING, der.secret_pkcs8_der(), rng);
    der.zeroize();
    result.map_err(|_| INVALID)
}

pub(crate) fn install(id: &str, team: &str, topic: &str) -> Result<(), String> {
    let public = format!("apns:{id}:{team}:{topic}");
    if key_parts(&public).is_none() {
        return Err("invalid APNs key ID, team ID or bundle ID".into());
    }
    let mut pem = Zeroizing::new(String::new());
    std::io::stdin()
        .take(KEY_LIMIT + 1)
        .read_to_string(&mut pem)
        .map_err(|_| "could not read APNs key from stdin")?;
    if pem.len() as u64 > KEY_LIMIT {
        return Err("APNs key is too large".into());
    }
    key(&pem, &SystemRandom::new())?;
    let mut db = open(&lifecycle::home()?)?;
    transaction(&mut db, true, |db| {
        let public = text_param(&public);
        exec(db, &[b"DELETE FROM push_keys WHERE public_key LIKE 'apns:%' AND public_key<>?", &public])?;
        exec(db, &[b"INSERT INTO push_keys(public_key,private_key,created_at) VALUES (?,?,?)
            ON CONFLICT(public_key) DO UPDATE SET private_key=excluded.private_key,created_at=excluded.created_at",
            &public, &text_param(&pem), &integer(now_ms()?)])
    }).map_err(|_| "could not save APNs key")?;
    println!("Saved APNs key");
    Ok(())
}

struct CachedJwt {
    fingerprint: [u8; 32],
    issued: i64,
    token: Zeroizing<String>,
}

fn signed_jwt(
    id: &str,
    team: &str,
    pem: &str,
    now: i64,
) -> Result<Zeroizing<String>, &'static str> {
    let rng = SystemRandom::new();
    let key = key(pem, &rng)?;
    let mut token = Zeroizing::new(format!(
        "{}.{}",
        B64.encode(json!({"alg":"ES256","kid":id}).to_string()),
        B64.encode(json!({"iss":team,"iat":now}).to_string())
    ));
    let signed = key
        .sign(&rng, token.as_bytes())
        .map_err(|_| "could not sign APNs JWT")?;
    token.push('.');
    token.push_str(&B64.encode(signed.as_ref()));
    Ok(token)
}

fn authorization(
    sub: &Subscription,
    id: &str,
    team: &str,
    now: i64,
) -> Result<Zeroizing<String>, &'static str> {
    let mut digest = Sha256::new();
    digest.update(sub.public.as_bytes());
    digest.update([0]);
    digest.update(sub.private.as_bytes());
    let fingerprint: [u8; 32] = digest.finalize().into();
    let mut cache = JWT.lock().unwrap();
    if let Some(jwt) = cache.as_ref().filter(|jwt| {
        jwt.fingerprint == fingerprint && (jwt.issued..jwt.issued + CACHE_SECONDS).contains(&now)
    }) {
        return Ok(jwt.token.clone());
    }
    let token = signed_jwt(id, team, &sub.private, now)?;
    *cache = Some(CachedJwt {
        fingerprint,
        issued: now,
        token: token.clone(),
    });
    Ok(token)
}

fn discard(token: &str) {
    let mut cache = JWT.lock().unwrap();
    if cache
        .as_ref()
        .is_some_and(|jwt| jwt.token.as_str() == token)
    {
        *cache = None;
    }
}

pub(super) fn payload(message: &Value) -> Value {
    let url = message["url"].as_str().unwrap_or("/sessions");
    json!({
        "aps": {
            "alert": {"title": message["title"], "body": message["body"]},
            "sound": "default",
            "thread-id": message["session"].as_str().unwrap_or("agentpack-test"),
        },
        "url": format!("agentpack:/{url}"),
    })
}

fn client() -> reqwest::blocking::ClientBuilder {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .http2_prior_knowledge()
        .timeout(Duration::from_secs(10))
}

pub(super) fn send(sub: &Subscription, message: &Value) -> Result<bool, String> {
    let (host, token) = endpoint(&sub.endpoint).ok_or("invalid push provider")?;
    let client = APNS
        .as_ref()
        .map_err(|_| "could not initialize APNs transport")?;
    send_at(sub, message, client, &format!("{host}/3/device/{token}"))
}

fn send_at(
    sub: &Subscription,
    message: &Value,
    client: &reqwest::blocking::Client,
    url: &str,
) -> Result<bool, String> {
    let (id, team, topic) = key_parts(&sub.public).ok_or("APNs key is not configured")?;
    let body = payload(message).to_string();
    if body.len() > 4096 {
        return Err("APNs message exceeds 4096 bytes".into());
    }
    let tag = message["tag"].as_str().unwrap_or_default();
    let collapse = if tag.len() > 64 {
        B64.encode(Sha256::digest(tag.as_bytes()))
    } else {
        tag.to_owned()
    };
    let now = state::now_ms().map_err(|_| "read push clock")? / 1000;
    let mut retry = true;
    loop {
        let token = authorization(sub, id, team, now)?;
        let mut auth =
            reqwest::header::HeaderValue::from_str(&format!("bearer {}", token.as_str()))
                .map_err(|_| "could not encode APNs authorization")?;
        auth.set_sensitive(true);
        let response = client
            .post(url)
            .header(reqwest::header::AUTHORIZATION, auth)
            .header("Content-Type", "application/json")
            .header("apns-topic", topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", (now + 3600).to_string())
            .header("apns-collapse-id", &collapse)
            .body(body.clone())
            .send()
            .map_err(|_| "APNs is unreachable")?;
        let status = response.status().as_u16();
        let mut bytes = Vec::new();
        let reason = if matches!(status, 400 | 403) {
            response
                .take(1024)
                .read_to_end(&mut bytes)
                .map_err(|_| "could not read APNs response")?;
            serde_json::from_slice::<Value>(&bytes).unwrap_or_default()
        } else {
            Value::Null
        };
        match (status, reason["reason"].as_str()) {
            (200, _) => return Ok(false),
            (410, _) | (400, Some("BadDeviceToken" | "Unregistered")) => return Ok(true),
            (403, Some("ExpiredProviderToken" | "InvalidProviderToken")) => {
                discard(&token);
                if std::mem::take(&mut retry) {
                    continue;
                }
                return Err("APNs returned HTTP 403".into());
            }
            _ => return Err(format!("APNs returned HTTP {status}")),
        }
    }
}

#[cfg(test)]
mod tests;
