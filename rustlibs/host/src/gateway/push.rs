pub(crate) mod apns;

use super::*;
use crate::state::{self, obs::runtime::Runtime};
use base64::{
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD as B64},
    Engine,
};
use ring::{
    aead, agreement, hkdf,
    rand::{SecureRandom, SystemRandom},
    signature::{self, KeyPair},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        LazyLock,
    },
    time::Duration,
};
use url::Url;

const KEYS: Failure = (500, "push keys unavailable");
const SUBSCRIPTIONS: Failure = (500, "push subscription unavailable");
const REFUSED: Failure = (
    502,
    "The push service refused the notification. Turn push off and on again on this device.",
);
const CURRENT: &str = "SELECT public_key FROM push_keys WHERE public_key NOT LIKE 'apns:%' ORDER BY created_at,public_key LIMIT 1";
const SIGNING: &signature::EcdsaSigningAlgorithm = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
static CLIENT: LazyLock<ureq::Agent> = LazyLock::new(|| update::https(Duration::from_secs(10), 0));

#[derive(Deserialize)]
struct Subscribe {
    endpoint: String,
    keys: Option<Keys>,
    #[serde(rename = "expirationTime")]
    _expiration_time: Option<i64>,
}
#[derive(Default, Deserialize)]
struct Keys {
    p256dh: String,
    auth: String,
}
#[derive(Deserialize)]
struct Endpoint {
    #[serde(default)]
    endpoint: String,
}

fn provider(endpoint: &str) -> Option<Url> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    if endpoint
        .split_once("://")?
        .1
        .split(['/', '?', '#'])
        .next()?
        .contains('@')
    {
        return None;
    }
    let allowed = [
        "fcm.googleapis.com",
        "android.googleapis.com",
        "push.services.mozilla.com",
        "push.apple.com",
        "notify.windows.com",
    ];
    (endpoint.len() <= 2048
        && url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && allowed.iter().any(|service| {
            host == *service
                || host
                    .strip_suffix(service)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        }))
    .then_some(url)
}

fn public_key(db: &mut Handle) -> Result<String, Failure> {
    let current = |db: &mut Handle| {
        usage::rows(db, CURRENT, &[], 1, db_string)
            .map(|mut rows| rows.pop())
            .map_err(|_| KEYS)
    };
    if let Some(public) = current(db)? {
        return Ok(public);
    }
    let rng = SystemRandom::new();
    let document = signature::EcdsaKeyPair::generate_pkcs8(SIGNING, &rng).map_err(|_| KEYS)?;
    let pair =
        signature::EcdsaKeyPair::from_pkcs8(SIGNING, document.as_ref(), &rng).map_err(|_| KEYS)?;
    // ring's P-256 PKCS#8 v1 output embeds an RFC 5915 ECPrivateKey with a 32-byte scalar.
    let document = document.as_ref();
    let marker = [0x02, 0x01, 0x01, 0x04, 0x20];
    let start = document
        .windows(marker.len())
        .position(|field| field == marker)
        .ok_or(KEYS)?
        + marker.len();
    let private = document.get(start..start + 32).ok_or(KEYS)?;
    let public = pair.public_key().as_ref();
    signature::EcdsaKeyPair::from_private_key_and_public_key(SIGNING, private, public, &rng)
        .map_err(|_| KEYS)?;
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO push_keys(public_key,private_key,created_at)
        SELECT ?,?,? WHERE NOT EXISTS(SELECT 1 FROM push_keys WHERE public_key NOT LIKE 'apns:%')",
            &text_param(&B64.encode(public)),
            &text_param(&B64.encode(private)),
            &integer(now_ms()?),
        ],
    )
    .map_err(|_| KEYS)?;
    current(db)?.ok_or(KEYS)
}

pub(super) fn key(g: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    Ok(json_response(format!(
        "{}\n",
        json!({"public_key":public_key(g.db)?})
    )))
}

fn email(g: &mut Gateway, call: &Call) -> Result<String, Failure> {
    if call.caller != Caller::Browser {
        return Err((403, "push notifications need a signed-in account"));
    }
    Ok(account(g.db, call)?.email)
}

fn empty() -> Reply {
    Response::from_data(Vec::new()).with_status_code(204)
}

pub(super) fn subscribe(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let email = email(g, call)?;
    if request.method() == &Method::Delete {
        let input: Endpoint = read_input(request)?;
        unsubscribe(g.db, &input.endpoint, &email).map_err(|_| SUBSCRIPTIONS)?;
        return Ok(empty());
    }
    let input: Subscribe = read_input(request)?;
    const INVALID: Failure = (400, "invalid push subscription");
    let (keys, public) = if apns::endpoint(&input.endpoint).is_some() {
        (Keys::default(), String::new())
    } else {
        let keys = input.keys.ok_or(INVALID)?;
        if provider(&input.endpoint).is_none()
            || [&keys.p256dh, &keys.auth]
                .into_iter()
                .any(|v| v.is_empty() || v.len() > 256)
        {
            return Err(INVALID);
        }
        (keys, public_key(g.db)?)
    };
    let node = usage::local(g.db).map_err(|_| SUBSCRIPTIONS)?;
    execute(g.db, DB_EXEC, &[b"INSERT INTO push_subscriptions(endpoint,email,p256dh,auth,public_key,created_node,created_at)
        VALUES (?,?,?,?,?,?,?) ON CONFLICT(endpoint) DO UPDATE SET email=excluded.email,p256dh=excluded.p256dh,
        auth=excluded.auth,public_key=excluded.public_key,created_node=excluded.created_node,created_at=excluded.created_at,
        event_mask=CASE WHEN push_subscriptions.email=excluded.email THEN push_subscriptions.event_mask ELSE 3 END",
        &text_param(&input.endpoint), &text_param(&email), &text_param(&keys.p256dh), &text_param(&keys.auth),
        &text_param(&public), &text_param(&node), &integer(now_ms()?)])
        .map_err(|_| SUBSCRIPTIONS)?;
    Ok(empty())
}

pub(super) fn preferences(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        endpoint: String,
        needs_you: bool,
        finished: bool,
    }
    let email = email(g, call)?;
    let input: Input = read_input(request)?;
    if apns::endpoint(&input.endpoint).is_none() {
        return Err((400, "invalid Apple push subscription"));
    }
    let mask = i64::from(input.needs_you) | (i64::from(input.finished) << 1);
    if integer_query(g.db, b"UPDATE push_subscriptions SET event_mask=? WHERE endpoint=? AND email=? RETURNING 1", &[
        &integer(mask), &text_param(&input.endpoint), &text_param(&email),
    ]).map_err(|_| SUBSCRIPTIONS)? != Some(1) {
        return Err((404, "push subscription not found"));
    }
    Ok(empty())
}

fn unsubscribe(db: &mut Handle, endpoint: &str, email: &str) -> Result<(), String> {
    execute(
        db,
        DB_EXEC,
        &[
            b"DELETE FROM push_subscriptions WHERE endpoint=?1 AND (?2='' OR email=?2)",
            &text_param(endpoint),
            &text_param(email),
        ],
    )
}

struct Subscription {
    endpoint: String,
    keys: Keys,
    node: String,
    public: String,
    private: zeroize::Zeroizing<String>,
    created_at: i64,
    event_mask: i64,
}
fn subscribers(
    db: &mut Handle,
    endpoint: &str,
    email: &str,
    scope: &str,
    owner: Option<&str>,
) -> Result<Vec<Subscription>, String> {
    usage::rows(db, "SELECT s.endpoint,s.p256dh,s.auth,s.created_node,coalesce(k.public_key,''),coalesce(k.private_key,''),s.created_at,s.event_mask FROM push_subscriptions s
        JOIN users u ON u.email=s.email LEFT JOIN push_keys k ON k.public_key=CASE WHEN s.endpoint LIKE 'apns:%'
            THEN (SELECT public_key FROM push_keys WHERE public_key LIKE 'apns:%' ORDER BY created_at DESC,public_key LIMIT 1)
            ELSE s.public_key END
        WHERE (k.public_key IS NOT NULL OR s.endpoint LIKE 'apns:%') AND u.disabled=0 AND s.created_at>=u.sessions_valid_after
        AND (?1='' OR s.endpoint=?1) AND (?2='' OR s.email=?2) AND (?3='' OR s.created_node=?3)
        AND (?4 OR s.email=?5 OR (?5='' AND u.role='owner'))",
        &[&text_param(endpoint), &text_param(email), &text_param(scope), &integer(i64::from(owner.is_none())), &text_param(owner.unwrap_or_default())],
        8, |row| Ok(Subscription { endpoint: db_string(row)?, keys: Keys { p256dh: db_string(row)?, auth: db_string(row)? },
            node: db_string(row)?, public: db_string(row)?, private: zeroize::Zeroizing::new(db_string(row)?), created_at: take_integer(row)?, event_mask: take_integer(row)? }))
}

pub(super) fn test(g: &mut Gateway, mut request: Request, call: &Call) {
    let subscription = (|| {
        let email = email(g, call)?;
        let Endpoint { endpoint } = read_input(&mut request)?;
        subscribers(g.db, &endpoint, &email, "", None)
            .map_err(|_| SUBSCRIPTIONS)?
            .into_iter()
            .next()
            .ok_or((404, "this browser is not subscribed"))
    })();
    let subscription = match subscription {
        Ok(subscription) => subscription,
        Err(err) => return call.finish(request, Err(err)),
    };
    let jobs = g.push_tests.clone();
    if jobs.fetch_add(1, Ordering::AcqRel) >= 8 {
        jobs.fetch_sub(1, Ordering::AcqRel);
        return call.finish(request, Err((503, "push delivery is busy")));
    }
    let home = g.archive.home.to_owned();
    let observation = g.logs.hook.current.borrow().clone();
    std::thread::spawn(move || {
        let message = json!({"title":"agentpack","body":"Notifications from this gateway reach this device.","tag":"agentpack-test","url":"/sessions"});
        let result = subscription.send(&message).and_then(|gone| {
            if gone {
                subscription.forget(&mut open(&home)?)?;
            }
            Ok(())
        });
        let reply = match result {
            Ok(()) => empty(),
            Err(err) => {
                observation.lock().unwrap().fail(&err);
                error(REFUSED.0, REFUSED.1)
            }
        };
        http::respond(request, reply);
        jobs.fetch_sub(1, Ordering::AcqRel);
    });
}

fn base64(s: &str) -> Result<Vec<u8>, &'static str> {
    B64.decode(s)
        .or_else(|_| URL_SAFE.decode(s))
        .map_err(|_| "invalid push keys")
}

impl Subscription {
    fn forget(&self, db: &mut Handle) -> Result<(), String> {
        let public = if self.endpoint.starts_with("apns:") {
            ""
        } else {
            &self.public
        };
        execute(db, DB_EXEC, &[b"DELETE FROM push_subscriptions WHERE endpoint=? AND created_at=? AND public_key=? AND p256dh=? AND auth=?",
            &text_param(&self.endpoint), &integer(self.created_at), &text_param(public), &text_param(&self.keys.p256dh), &text_param(&self.keys.auth)])
    }

    fn send(&self, message: &Value) -> Result<bool, String> {
        if self.endpoint.starts_with("apns:") {
            return apns::send(self, message);
        }
        let url = provider(&self.endpoint).ok_or("invalid push provider")?;
        let rng = SystemRandom::new();
        let body = encrypt(
            &rng,
            &self.keys,
            &serde_json::to_vec(message).map_err(|_| "encode push message")?,
        )
        .map_err(|_| "encrypt push message")?;
        let authorization = self.authorization(&rng, &url)?;
        let tag = message["tag"].as_str().unwrap_or_default();
        let digest = Sha256::digest(serde_json::to_vec(tag).map_err(|_| "encode push topic")?);
        let topic: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let response = CLIENT
            .post(url.as_str())
            .header("Content-Type", "application/octet-stream")
            .header("Content-Encoding", "aes128gcm")
            .header("Authorization", authorization)
            .header("TTL", "3600")
            .header("Urgency", "high")
            .header("Topic", topic)
            .send(body.as_slice())
            .map_err(|_| "push service unreachable")?;
        match response.status().as_u16() {
            404 | 410 => Ok(true),
            status if status >= 300 => Err(format!("push service returned HTTP {status}")),
            _ => Ok(false),
        }
    }

    fn authorization(&self, rng: &SystemRandom, url: &Url) -> Result<String, &'static str> {
        let private = zeroize::Zeroizing::new(base64(&self.private)?);
        let public = base64(&self.public)?;
        let mut scalar = zeroize::Zeroizing::new([0; 32]);
        let start = 32usize
            .checked_sub(private.len())
            .ok_or("invalid push signing key")?;
        scalar[start..].copy_from_slice(&private);
        let key = signature::EcdsaKeyPair::from_private_key_and_public_key(
            SIGNING, &*scalar, &public, rng,
        )
        .map_err(|_| "invalid push signing key")?;
        let exp = state::now_ms().map_err(|_| "read push clock")? / 1000 + 43_200;
        let claims = json!({"aud":url.origin().ascii_serialization(), "exp":exp, "sub":"https://github.com/olegpustovit/agentpack"});
        let token = format!(
            "{}.{}",
            B64.encode(br#"{"alg":"ES256","typ":"JWT"}"#),
            B64.encode(claims.to_string())
        );
        let signed = key
            .sign(rng, token.as_bytes())
            .map_err(|_| "sign push request")?;
        Ok(format!(
            "vapid t={token}.{}, k={}",
            B64.encode(signed.as_ref()),
            B64.encode(public)
        ))
    }
}

struct Length(usize);
impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}
fn expand<const N: usize>(
    prk: &hkdf::Prk,
    info: &[&[u8]],
) -> Result<[u8; N], ring::error::Unspecified> {
    let mut result = [0; N];
    prk.expand(info, Length(N))?.fill(&mut result)?;
    Ok(result)
}
fn encrypt(
    rng: &SystemRandom,
    keys: &Keys,
    payload: &[u8],
) -> Result<Vec<u8>, ring::error::Unspecified> {
    const RECORD: u32 = 4096;
    // The total request, including the 86-byte header, must fit a 4096-byte push message.
    if payload.len() > RECORD as usize - 86 - 1 - aead::MAX_TAG_LEN {
        return Err(ring::error::Unspecified);
    }
    let receiver = base64(&keys.p256dh).map_err(|_| ring::error::Unspecified)?;
    let auth = base64(&keys.auth).map_err(|_| ring::error::Unspecified)?;
    if auth.len() != 16 {
        return Err(ring::error::Unspecified);
    }
    let key = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, rng)?;
    let sender = key.compute_public_key()?;
    let sender = sender.as_ref();
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &receiver);
    let ikm = agreement::agree_ephemeral(key, &peer, |secret| {
        expand::<32>(
            &hkdf::Salt::new(hkdf::HKDF_SHA256, &auth).extract(secret),
            &[b"WebPush: info\0", &receiver, sender],
        )
    })??;
    let mut salt = [0; 16];
    rng.fill(&mut salt)?;
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(&ikm);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(
        &aead::AES_128_GCM,
        &expand::<16>(&prk, &[b"Content-Encoding: aes128gcm\0"])?,
    )?);
    let nonce =
        aead::Nonce::assume_unique_for_key(expand::<12>(&prk, &[b"Content-Encoding: nonce\0"])?);
    let mut ciphertext = payload.to_vec();
    ciphertext.push(2);
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut ciphertext)?;
    let mut body = Vec::with_capacity(86 + ciphertext.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&RECORD.to_be_bytes());
    body.push(sender.len() as u8);
    body.extend_from_slice(sender);
    body.extend(ciphertext);
    Ok(body)
}

fn open(home: &std::path::Path) -> Result<Handle, String> {
    state::bootstrap::open(home, &libraries::load_pinned("db")?)
}
#[derive(Default)]
struct Watch {
    scope: Option<String>,
    seen: HashMap<String, String>,
    sent: HashMap<String, (&'static str, i64)>,
}

pub(super) fn spawn(home: PathBuf, logs: Arc<Runtime>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut db = match open(&home) {
            Ok(db) => db,
            Err(err) => return replication::failure(&logs, "gateway.push", &err),
        };
        let mut watcher = Watch::default();
        while !stop.load(Ordering::Acquire) {
            if let Err(err) = watcher.pass(&mut db, &stop, Subscription::send) {
                replication::failure(&logs, "gateway.push", &err);
            }
            std::thread::park_timeout(Duration::from_secs(3));
        }
    });
}

fn delivery_scope(db: &mut Handle) -> Result<Option<String>, String> {
    let (local, main, released) = usage::rows(
        db,
        "SELECT node_id,
        coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''),
        EXISTS(SELECT 1 FROM main_release WHERE epoch>=coalesce((SELECT CAST(value AS INTEGER)
        FROM mesh_settings WHERE key='main_epoch'),0)) FROM local_node WHERE id=1",
        &[],
        3,
        |row| Ok((db_string(row)?, db_string(row)?, take_integer(row)? != 0)),
    )?
    .pop()
    .ok_or("missing local node")?;
    if main.is_empty() {
        Ok(Some(local))
    } else if main == local && !released {
        Ok(Some(String::new()))
    } else {
        Ok(None)
    }
}

struct Session {
    id: String,
    node: String,
    name: String,
    project: String,
    harness: String,
    state: String,
    owner: String,
    seq: i64,
    waiting: String,
    incarnation: String,
    crew: Value,
}
fn sessions(db: &mut Handle) -> Result<Vec<Session>, String> {
    usage::rows(db, "SELECT id,node_id,name,directory,worktree_of,definition_root,harness,conversation_state,owner_email,last_seq,waiting,
        CASE WHEN json_valid(started_by) THEN coalesce(json_extract(started_by,'$.incarnation'),'') ELSE '' END,crew_link FROM sessions
        WHERE transport='acp' AND ended_at=0 AND archived_at=0 AND hidden=0 AND parent_id=''", &[], 13, |row| {
        let (id, node, name, directory, main, root) = (db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?);
        let project = usage::project(&directory, &main, &root).to_owned();
        Ok(Session { id, node, name, project, harness: db_string(row)?, state: db_string(row)?, owner: db_string(row)?, seq: take_integer(row)?,
            waiting: db_string(row)?, incarnation: db_string(row)?, crew: serde_json::from_str(&db_string(row)?).unwrap_or_default() })
    })
}

fn waiting(raw: &str, now: i64) -> bool {
    #[derive(Deserialize)]
    struct Wait {
        #[serde(default)]
        until: i64,
    }
    serde_json::from_str::<Vec<Wait>>(raw)
        .is_ok_and(|items| items.iter().any(|item| item.until == 0 || item.until > now))
}

impl Watch {
    fn pass(
        &mut self,
        db: &mut Handle,
        stop: &AtomicBool,
        mut send: impl FnMut(&Subscription, &Value) -> Result<bool, String>,
    ) -> Result<(), String> {
        let Some(scope) = delivery_scope(db)? else {
            self.scope = None;
            return Ok(());
        };
        if integer_query(
            db,
            b"SELECT EXISTS(SELECT 1 FROM push_subscriptions WHERE ?1='' OR created_node=?1)",
            &[&text_param(&scope)],
        )? != Some(1)
        {
            self.scope = None;
            return Ok(());
        }
        let now = state::now_ms()?;
        let rows = sessions(db)?;
        let baseline = self.scope.as_deref() != Some(scope.as_str());
        self.scope = Some(scope.clone());
        let previous = std::mem::take(&mut self.seen);
        let mut failures = Vec::new();
        'sessions: for mut session in rows {
            if session.state == "idle" && waiting(&session.waiting, now) {
                session.state = "waiting".into();
            }
            let before = previous.get(&session.id).map_or("", String::as_str);
            self.seen.insert(session.id.clone(), session.state.clone());
            let kind = match (baseline, session.state.as_str(), before) {
                (false, "needs_you", prior) if prior != "needs_you" => "needs_you",
                (false, "idle", "working" | "waiting") => "finished",
                _ => continue,
            };
            let stamp = (kind, session.seq);
            if self.sent.get(&session.id) == Some(&stamp) {
                continue;
            }
            self.sent.insert(session.id.clone(), stamp);
            let subscriptions = subscribers(db, "", "", &scope, Some(&session.owner))?;
            for sub in subscriptions {
                let bit = if kind == "needs_you" { 1 } else { 2 };
                if sub.event_mask & bit == 0 { continue; }
                if stop.load(Ordering::Acquire) || self.scope != delivery_scope(db)? {
                    break 'sessions;
                }
                let result = message(db, &session, kind, &sub.node, now)
                    .and_then(|message| send(&sub, &message))
                    .and_then(|gone| if gone { sub.forget(db) } else { Ok(()) });
                if let Err(err) = result {
                    failures.push(err);
                }
            }
        }
        self.sent.retain(|id, _| self.seen.contains_key(id));
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }
}

fn message(
    db: &mut Handle,
    session: &Session,
    kind: &str,
    subscribed_node: &str,
    now: i64,
) -> Result<Value, String> {
    let machine = if session.node.is_empty() || session.node == subscribed_node {
        "local"
    } else {
        &session.node
    };
    let mut agent = match session.harness.as_str() {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "agy" => "Antigravity",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        other => other,
    }
    .to_owned();
    if machine != "local" {
        if let Some(name) = usage::rows(
            db,
            "SELECT name FROM mesh_nodes WHERE node_id=? AND name<>''",
            &[&text_param(machine)],
            1,
            db_string,
        )?
        .pop()
        {
            agent.push_str(" on ");
            agent.push_str(&name);
        }
    }
    if !session.name.is_empty() {
        agent.push_str(" · ");
        agent.push_str(&session.name);
    }
    let escape = |value: &str| {
        url::form_urlencoded::byte_serialize(value.as_bytes())
            .collect::<String>()
            .replace('+', "%20")
    };
    let turn = session.crew["turn_chat"] == true;
    let (title, href) = if turn {
        let id = session.crew["agent_id"].as_str().unwrap_or_default();
        let name = usage::rows(db, "SELECT coalesce(json_extract(spec,'$.name'),'') FROM crew_agents WHERE account=? AND id=?",
            &[&text_param(&session.incarnation), &text_param(id)], 1, db_string).ok().and_then(|mut names| names.pop())
            .filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "Agent".into());
        (
            name,
            format!(
                "/agents/t/{}",
                escape(session.crew["thread_id"].as_str().unwrap_or_default())
            ),
        )
    } else {
        let path = std::path::Path::new(&session.project);
        let title = path.file_name().unwrap_or_else(|| {
            if path.has_root() {
                std::ffi::OsStr::new(std::path::MAIN_SEPARATOR_STR)
            } else {
                std::ffi::OsStr::new(".")
            }
        });
        (
            title.to_string_lossy().into_owned(),
            format!("/sessions/{}/{}", escape(machine), escape(&session.id)),
        )
    };
    let mut message = json!({"title":title,"tag":format!("session:{}",session.id),"url":href,"session":session.id,"machine":machine,"timestamp":now});
    let mut detail = if kind == "finished" {
        "Finished · ready for review"
    } else {
        "Has a question for you"
    }
    .to_owned();
    if kind == "needs_you" {
        let request = usage::rows(db, "SELECT json_extract(body,'$.payload') FROM conversation_events e
            WHERE session_id=? AND kind='permission_request' AND NOT EXISTS(SELECT 1 FROM conversation_events r
            WHERE r.session_id=e.session_id AND r.seq>e.seq AND r.kind='permission_result'
            AND json_extract(r.body,'$.payload.requestId')=json_extract(e.body,'$.payload.requestId')) ORDER BY seq DESC LIMIT 1",
            &[&text_param(&session.id)], 1, |row| serde_json::from_str::<Value>(&db_string(row)?).map_err(|_| "invalid permission request".into()))?.pop();
        if let Some(request) =
            request.filter(|r| r["requestId"].as_str().is_some_and(|id| !id.is_empty()))
        {
            let verb = match request["tool"].as_str().unwrap_or_default() {
                "execute" => "run a command",
                "edit" => "edit files",
                "delete" => "delete files",
                "move" => "move files",
                "fetch" => "fetch a URL",
                "read" => "read files",
                _ => "use a tool",
            };
            detail = format!("Wants to {verb}");
            message["request_id"] = request["requestId"].clone();
            let actions: Vec<_> = request["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let (action, title) = match option["kind"].as_str()? {
                        "allow_once" => ("allow", "Allow once"),
                        "reject_once" => ("deny", "Deny"),
                        _ => return None,
                    };
                    Some(json!({"action":action,"title":title,"option_id":option["id"]}))
                })
                .collect();
            if !actions.is_empty() {
                message["actions"] = json!(actions);
            }
        }
    }
    message["body"] = json!(format!("{agent}\n{detail}"));
    Ok(message)
}

#[cfg(test)]
#[test]
fn push_watch_matches_go_transition_and_main_fixtures() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(std::path::Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(fixture.path(), &lib).unwrap();
    let local = usage::local(&mut db).unwrap();
    let write = |db: &mut Handle, sql: &[u8], args: &[&[u8]]| {
        let mut query = vec![sql];
        query.extend_from_slice(args);
        execute(db, DB_EXEC, &query).unwrap();
    };
    write(&mut db,b"INSERT INTO users(email,password_hash,role,incarnation) VALUES ('owner@example.com','fixture','owner','fixture')",&[]);
    write(
        &mut db,
        b"INSERT INTO push_keys(public_key,private_key,created_at) VALUES ('apns:KEY1234567:TEAM123456:space.microapps.agentpack','fixture',0),('key','secret',1),('newer','new-secret',2)",
        &[],
    );
    assert_eq!(public_key(&mut db).unwrap(), "key");
    write(&mut db,b"INSERT INTO push_subscriptions(endpoint,email,p256dh,auth,public_key,created_node,created_at)
        VALUES ('local','owner@example.com','ecdh','auth','key',?1,10),('other','owner@example.com','ecdh','auth','key','peer',11)",&[&text_param(&local)]);
    let device = format!("apns:development:{}", "ab".repeat(32));
    write(
        &mut db,
        b"INSERT INTO push_subscriptions(endpoint,email,created_node,created_at)
        VALUES (?,'owner@example.com','peer',12)",
        &[&text_param(&device)],
    );
    write(&mut db,b"INSERT INTO sessions(id,directory,harness,transport,conversation_state,node_id,parent_id)
        VALUES ('session-a','/work/api','claude','acp','working',?1,''),('helper','/work/api','claude','acp','working',?1,'session-a')",&[&text_param(&local)]);
    let mut watch = Watch::default();
    let stop = AtomicBool::new(false);
    let pass = |watch: &mut Watch, db: &mut Handle| {
        let mut delivered = Vec::new();
        watch
            .pass(db, &stop, |sub, message| {
                delivered.push((sub.endpoint.clone(), message.clone()));
                Ok(false)
            })
            .unwrap();
        delivered
    };
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db,br#"INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-a',4,
        '{"seq":4,"kind":"permission_request","payload":{"requestId":"p1","tool":"execute","summary":"private arguments","options":[{"id":"yes","kind":"allow_once"},{"id":"always","kind":"allow_always"},{"id":"no","kind":"reject_once"}]}}')"#,&[]);
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='needs_you',last_seq=4,title='private prompt'",
        &[],
    );
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 1);
    let (endpoint, message) = &messages[0];
    assert_eq!(endpoint, "local");
    assert_eq!(message["title"], "api");
    assert_eq!(message["body"], "Claude Code\nWants to run a command");
    assert_eq!(message["url"], "/sessions/local/session-a");
    assert_eq!(message["actions"].as_array().unwrap().len(), 2);
    assert!(!message.to_string().contains("private"));
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='working',last_seq=5",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        br#"UPDATE sessions SET conversation_state='idle',last_seq=6,waiting='[{"kind":"task"}]'"#,
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET waiting=''", &[]);
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].1["body"],
        "Claude Code\nFinished · ready for review"
    );
    write(
        &mut db,
        b"INSERT INTO mesh_settings(key,value) VALUES ('main_node',?1),('main_epoch','1')",
        &[&text_param(&local)],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='needs_you',last_seq=7",
        &[],
    );
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 3);
    assert!(messages.iter().any(|(endpoint, _)| endpoint == "other"));
    assert!(messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"UPDATE push_subscriptions SET event_mask=2 WHERE endpoint=?", &[&text_param(&device)]);
    write(&mut db, b"UPDATE sessions SET conversation_state='working',last_seq=8", &[]);
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET conversation_state='needs_you',last_seq=9", &[]);
    let messages = pass(&mut watch, &mut db);
    assert_eq!(messages.len(), 2);
    assert!(!messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"UPDATE sessions SET conversation_state='working',last_seq=10", &[]);
    assert!(pass(&mut watch, &mut db).is_empty());
    write(&mut db, b"UPDATE sessions SET conversation_state='idle',last_seq=11", &[]);
    let messages = pass(&mut watch, &mut db);
    assert!(messages.iter().any(|(endpoint, _)| endpoint == &device));
    write(&mut db, b"INSERT INTO main_release(epoch) VALUES (1)", &[]);
    assert!(delivery_scope(&mut db).unwrap().is_none());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='working',last_seq=12",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
    write(
        &mut db,
        b"UPDATE sessions SET conversation_state='idle',last_seq=13",
        &[],
    );
    assert!(pass(&mut watch, &mut db).is_empty());
}
