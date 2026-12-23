pub(crate) mod claim;

use super::*;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::path::Path;
use std::time::{Duration, Instant};

const APP_TOKEN: &str = "app-";
const APP_BEARER: &str = "Bearer app-";

const DUMMY_HASH: &str = "$2a$10$N9qo8uLOickgx2ZMRZoMyeIjZAgcfl7p92ldGxad68LJZdL17lhWy";
const INVALID_LOGIN: Failure = (401, "invalid email or password");
const SAVE_LOGIN: Failure = (500, "could not save login");
const ACCOUNT_UNAVAILABLE: Failure = (500, "account state unavailable");
const SESSION_FILTER: &str = "s.token_hash=? AND s.expires_at>? AND u.disabled=0 \
    AND s.created_at>=u.sessions_valid_after AND s.session_epoch=u.sessions_valid_after";

pub(super) struct BrowserSession {
    pub(super) owner: bool,
    pub(super) email: String,
    pub(super) incarnation: String,
    expires: i64,
}

pub(super) fn cookie_hash(request: &Request) -> Option<[u8; 33]> {
    cookie(request)
        .filter(|token| !token.starts_with(APP_TOKEN))
        .map(|token| token_hash(token.as_bytes()))
}

pub(super) fn is_app(request: &Request) -> bool {
    request.headers().iter().any(|header| {
        header.field.equiv("Authorization") && header.value.as_str().starts_with(APP_BEARER)
    })
}

pub(super) fn session_hash(request: &Request) -> Result<[u8; 33], Failure> {
    if is_app(request) {
        app_hash(request)
    } else {
        cookie_hash(request).ok_or(LOGIN)
    }
}

fn app_hash(request: &Request) -> Result<[u8; 33], Failure> {
    no_app_cookie(request)?;
    let bearer = unique_header(request, "Authorization")
        .ok()
        .flatten()
        .ok_or(LOGIN)?;
    let token = bearer.strip_prefix(APP_BEARER).ok_or(LOGIN)?;
    if token.len() != 64
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(LOGIN);
    }
    Ok(token_hash(&bearer.as_bytes()["Bearer ".len()..]))
}

fn no_app_cookie(request: &Request) -> Result<(), Failure> {
    match unique_header(request, "Cookie") {
        Ok(None) => Ok(()),
        _ => Err((403, "app bearer cannot be used with cookies")),
    }
}

fn token_hash(token: &[u8]) -> [u8; 33] {
    let mut hash = [4; 33];
    hash[1..].copy_from_slice(&Sha256::digest(token));
    hash
}

pub(super) fn authenticate(
    db: &mut Handle,
    hash: &[u8],
    now: i64,
) -> Result<Option<BrowserSession>, String> {
    let mut session = None;
    let sql = format!(
        "SELECT u.role='owner',s.email,s.expires_at,u.incarnation FROM auth_sessions s JOIN users u ON u.email=s.email WHERE {SESSION_FILTER}"
    );
    bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        &[hash, &integer(now)],
        4,
        |row| {
            session = Some(BrowserSession {
                owner: take_integer(row)? == 1,
                email: db_string(row)?,
                expires: take_integer(row)?,
                incarnation: db_string(row)?,
            });
            Ok(())
        },
    )?;
    Ok(session)
}

pub(super) fn browser_session(
    db: &mut Handle,
    hash: &[u8],
) -> Result<Option<BrowserSession>, Failure> {
    let now = now_ms()?;
    let session = authenticate(db, hash, now).map_err(|_| LOGIN)?;
    if session
        .as_ref()
        .is_some_and(|session| session.expires < now + SESSION_LIFETIME_MS - SESSION_SLIDE_MS)
    {
        return transaction(db, true, |db| {
            let session = authenticate(db, hash, now)
                .map_err(|_| LOGIN)?
                .ok_or(LOGIN)?;
            exec(
                db,
                &[
                    b"UPDATE auth_sessions SET expires_at=max(expires_at,?) WHERE token_hash=?",
                    &integer(now + SESSION_LIFETIME_MS),
                    hash,
                ],
            )
            .map_err(|_| LOGIN)?;
            Ok(Some(session))
        });
    }
    Ok(session)
}

pub(super) fn status(
    db: &mut Handle,
    request: &Request,
    home: &Path,
    call: &Call,
    offline: bool,
) -> Result<Reply, Failure> {
    let mut state = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT EXISTS(SELECT 1 FROM users),join_peer FROM local_node WHERE id=1",
        &[],
        2,
        |row| {
            state = Some((take_integer(row)? == 1, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| ACCOUNT_UNAVAILABLE)?;
    let (accounts, join_peer) = state.ok_or(ACCOUNT_UNAVAILABLE)?;
    let claimed = accounts || !join_peer.is_empty();
    let legacy = !claimed && legacy_hash(home)?.is_some();
    let email = call
        .hash
        .or_else(|| cookie_hash(request))
        .and_then(|hash| browser_session(db, &hash).ok().flatten())
        .map_or_else(String::new, |session| session.email);
    let mut response = serde_json::json!({"claimed":claimed,"legacy":legacy,"authenticated":!email.is_empty(),"email":email});
    let name = mesh::display_name();
    if !name.is_empty() {
        response["node_name"] = name.into();
    }
    if offline {
        response["offline"] = true.into();
    }
    if !join_peer.is_empty() {
        response["join_phase"] = if accounts {
            "ready"
        } else {
            "waiting_for_approval"
        }
        .into();
        if !accounts {
            response["joining"] = true.into();
        }
    }
    Ok(json_reply(&response))
}

pub(super) fn claimed(db: &mut Handle) -> Result<bool, Failure> {
    integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM users) OR (SELECT join_peer<>'' FROM local_node WHERE id=1)",
        &[],
    )
    .map_err(|_| ACCOUNT_UNAVAILABLE)?
    .map(|claimed| claimed == 1)
    .ok_or(ACCOUNT_UNAVAILABLE)
}

fn legacy_hash(home: &Path) -> Result<Option<String>, Failure> {
    let path = home.join("network/root-password");
    let unavailable = (500, "legacy account unavailable");
    match path.symlink_metadata() {
        Ok(info) if info.is_file() && info.len() <= 1024 => {
            let mut hash = String::new();
            std::fs::File::open(path)
                .map_err(|_| unavailable)?
                .take(1025)
                .read_to_string(&mut hash)
                .map_err(|_| unavailable)?;
            if hash.len() > 1024 {
                return Err(unavailable);
            }
            hash.parse::<bcrypt::HashParts>().map_err(|_| unavailable)?;
            Ok(Some(hash))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(unavailable),
    }
}

pub(super) fn login(
    db: &mut Handle,
    request: &mut Request,
    limits: &mut LoginLimits,
) -> Result<Reply, Failure> {
    let input = credentials(request, false)?;
    let app = match input.client.as_str() {
        "app" => true,
        "" => false,
        _ => return Err((400, "invalid request")),
    };
    if app {
        no_app_cookie(request)?;
    } else if unique_header(request, "Origin").is_ok_and(|origin| origin.is_none_or(str::is_empty))
    {
        return Err((403, "origin required"));
    }
    login_credentials(db, request, limits, &input.email, &input.password, app)
}

pub(super) fn login_credentials(
    db: &mut Handle,
    request: &Request,
    limits: &mut LoginLimits,
    email: &str,
    password: &str,
    app: bool,
) -> Result<Reply, Failure> {
    let email = accounts::normalize_email(email).ok();
    let (address, local) = client_address(request);
    if let Some(reply) = limits.refuse(address, local, email.as_deref().unwrap_or("")) {
        return Ok(reply);
    }
    let mut account = None;
    let read = if let Some(email) = email.as_ref() {
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT password_hash,disabled,sessions_valid_after FROM users WHERE email=?",
            &[&text_param(email)],
            3,
            |row| {
                account = Some((db_string(row)?, take_integer(row)? != 0, take_integer(row)?));
                Ok(())
            },
        )
    } else {
        Ok(())
    };
    let real_hash = account
        .as_ref()
        .map(|(hash, _, _)| hash.as_str())
        .filter(|hash| hash.parse::<bcrypt::HashParts>().is_ok());
    let password_bytes = password.as_bytes();
    // Unknown, malformed and disabled accounts still do a bcrypt comparison.
    let matched = bcrypt::verify(
        &password_bytes[..password_bytes.len().min(72)],
        real_hash.unwrap_or(DUMMY_HASH),
    )
    .unwrap_or(false);
    read.map_err(|_| (500, "login unavailable"))?;
    if !matched
        || real_hash.is_none()
        || !(12..=72).contains(&password_bytes.len())
        || account.as_ref().is_some_and(|(_, disabled, _)| *disabled)
    {
        limits.failed(address, email.as_deref().unwrap_or(""));
        return Err(INVALID_LOGIN);
    }
    let email = email.ok_or(INVALID_LOGIN)?;
    let (_, _, epoch) = account.ok_or(INVALID_LOGIN)?;
    issue_session(db, limits, &email, epoch, request.secure, app)
}

fn issue_session(
    db: &mut Handle,
    limits: &mut LoginLimits,
    email: &str,
    epoch: i64,
    secure: bool,
    app: bool,
) -> Result<Reply, Failure> {
    let now = now_ms()?;
    let expires = now + SESSION_LIFETIME_MS;
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| SAVE_LOGIN)?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let token = if app {
        format!("{APP_TOKEN}{token}")
    } else {
        token
    };
    let hash = token_hash(token.as_bytes());
    let email_param = text_param(email);
    let saved = transaction(db, true, |db| {
        exec(
            db,
            &[
                b"DELETE FROM auth_sessions WHERE expires_at<=?",
                &integer(now),
            ],
        )
        .map_err(|_| SAVE_LOGIN)?;
        let count = integer_query(db, b"SELECT count(*) FROM auth_sessions", &[])
            .map_err(|_| SAVE_LOGIN)?
            .ok_or(SAVE_LOGIN)?;
        if count >= 128 {
            return Ok(false);
        }
        if integer_query(db,b"SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND disabled=0 AND sessions_valid_after=?)", &[&email_param,&integer(epoch)]).map_err(|_| SAVE_LOGIN)? != Some(1) {
            return Err(INVALID_LOGIN);
        }
        exec(db, &[b"INSERT INTO auth_sessions(token_hash,email,created_at,expires_at,session_epoch) VALUES(?,?,?,?,?)", &hash, &email_param, &integer(now.max(epoch)), &integer(expires), &integer(epoch)]).map_err(|_| SAVE_LOGIN)?;
        Ok(true)
    })?;
    if !saved {
        return Err((429, "too many active logins"));
    }
    limits.failures.remove(&format!("email:{email}"));
    if app {
        return Ok(add(
            json_reply(&serde_json::json!({"authenticated":true,"email":email,"token":token})),
            "Cache-Control",
            "no-store",
        ));
    }
    let date = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_millis(expires as u64));
    let cookie =
        format!("agentpack_session={token}; Path=/; Expires={date}; HttpOnly; SameSite=Strict");
    let cookie = if secure {
        format!("__Host-{cookie}; Secure")
    } else {
        cookie
    };
    let response = json_reply(&serde_json::json!({"authenticated":true,"email":email}));
    Ok(add(response, "Set-Cookie", &cookie))
}

pub(super) fn logout(
    db: &mut Handle,
    request: &Request,
    call: &Call,
    all: bool,
    endpoint: Option<&str>,
) -> Result<Reply, Failure> {
    let hash = call.hash.or_else(|| cookie_hash(request)).ok_or(LOGIN)?;
    browser_session(db, &hash)?.ok_or(LOGIN)?;
    let unavailable = (
        500,
        if all {
            "could not sign out everywhere"
        } else {
            "could not sign out"
        },
    );
    let receipt = if all && is_app(request) {
        mutation_receipts::Receipt::from_request(request, "logout-all", "")?
    } else {
        None
    };
    transaction(db, true, |db| {
        let now = now_ms()?;
        let session = authenticate(db, &hash, now)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        if let Some(endpoint) = endpoint {
            super::push::unsubscribe(db, endpoint, &session.email).map_err(|_| unavailable)?;
        }
        if all {
            if let Some(receipt) = &receipt {
                receipt.begin(db)?;
            }
            let email = text_param(&session.email);
            if !accounts::revoke_sessions(db, &email, now).map_err(|_| unavailable)? {
                return Err(LOGIN);
            }
            if let Some(receipt) = &receipt {
                receipt.complete(db)?;
            }
        } else {
            exec(
                db,
                &[b"DELETE FROM auth_sessions WHERE token_hash=?", &hash],
            )
            .map_err(|_| unavailable)?;
        }
        Ok(())
    })?;
    let reply = Response::from_data(Vec::new()).with_status_code(204);
    if is_app(request) {
        return Ok(reply);
    }
    Ok(add(
        reply,
        "Set-Cookie",
        if request.secure {
            "__Host-agentpack_session=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Strict"
        } else {
            "agentpack_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict"
        },
    ))
}

fn json_reply(value: &Value) -> Reply {
    add(
        Response::from_data(format!("{value}\n").into_bytes()),
        "Content-Type",
        "application/json",
    )
}

fn credentials(request: &mut Request, claim: bool) -> Result<Credentials, Failure> {
    let mut data = Vec::new();
    let invalid = (400, "invalid request");
    request
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| invalid)?;
    if data.len() as u64 > BODY_LIMIT {
        return Err(invalid);
    }
    let mut input = serde_json::Deserializer::from_slice(&data).into_iter::<Credentials>();
    let credentials = input.next().ok_or(invalid)?.map_err(|_| invalid)?;
    if (claim && !credentials.client.is_empty())
        || (!claim && credentials.current_password.is_some())
    {
        return Err(invalid);
    }
    if input.next().is_some() {
        return Err((400, "expected one JSON object"));
    }
    Ok(credentials)
}

#[derive(Default)]
struct Credentials {
    email: String,
    password: String,
    client: String,
    current_password: Option<String>,
}

impl<'de> serde_core::Deserialize<'de> for Credentials {
    fn deserialize<D: serde_core::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        use serde_core::de::{Error, MapAccess, Visitor};

        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Credentials;

            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("login credentials")
            }

            fn visit_unit<E: Error>(self) -> Result<Credentials, E> {
                Ok(Credentials::default())
            }

            fn visit_map<M: MapAccess<'de>>(self, mut fields: M) -> Result<Credentials, M::Error> {
                let mut credentials = Credentials::default();
                // Go decodes case-insensitive fields in wire order and ignores null values.
                while let Some(field) = fields.next_key::<String>()? {
                    let destination = if field.eq_ignore_ascii_case("email") {
                        &mut credentials.email
                    } else if field.eq_ignore_ascii_case("password") {
                        &mut credentials.password
                    } else if field.eq_ignore_ascii_case("client") {
                        &mut credentials.client
                    } else if field.eq_ignore_ascii_case("current_password") {
                        if let Some(value) = fields.next_value::<Option<String>>()? {
                            credentials.current_password = Some(value);
                        } else {
                            credentials.current_password.get_or_insert_default();
                        }
                        continue;
                    } else {
                        return Err(Error::unknown_field(&field, &["email", "password"]));
                    };
                    if let Some(value) = fields.next_value::<Option<String>>()? {
                        *destination = value;
                    }
                }
                Ok(credentials)
            }
        }
        input.deserialize_any(Fields)
    }
}

pub(super) fn client_address(request: &Request) -> (IpAddr, bool) {
    let ip = request
        .client
        .or_else(|| {
            request
                .remote_addr()
                .map(|address| address.ip().to_canonical())
        })
        .unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED));
    // The Go gateway groups IPv6 sources by /64 before applying its limiter.
    if let IpAddr::V6(ip) = ip {
        return (
            IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & (u128::MAX << 64))),
            false,
        );
    }
    (ip, ip.is_loopback())
}

#[derive(Default)]
pub(super) struct LoginLimits {
    reset: Option<Instant>,
    attempts: HashMap<IpAddr, u8>,
    total: u16,
    failures: HashMap<String, (u8, Instant, Instant)>,
}

impl LoginLimits {
    fn keys(address: IpAddr, email: &str) -> [String; 2] {
        [format!("address:{address}"), format!("email:{email}")]
    }

    fn refuse(&mut self, address: IpAddr, local: bool, email: &str) -> Option<Reply> {
        let wait = self.wait(address, local, email)?;
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        Some(add(
            error(429, "too many attempts; retry later"),
            "Retry-After",
            &seconds.max(1).to_string(),
        ))
    }

    fn wait(&mut self, address: IpAddr, local: bool, email: &str) -> Option<Duration> {
        let now = Instant::now();
        if self.reset.is_none_or(|end| now >= end) {
            self.reset = Some(now + Duration::from_secs(60));
            self.attempts.clear();
            self.total = 0;
        }
        let attempts = self.attempts.entry(address).or_default();
        let mut wait = Duration::ZERO;
        if *attempts >= 10 || (!local && self.total >= 100) {
            wait = self.reset.unwrap().saturating_duration_since(now);
        } else {
            *attempts += 1;
            self.total = self.total.saturating_add(1);
        }
        let keys = Self::keys(address, email);
        for key in &keys[..if local { 1 } else { 2 }] {
            if let Some((_, _, until)) = self.failures.get(key) {
                wait = wait.max(until.saturating_duration_since(now));
            }
        }
        (!wait.is_zero()).then_some(wait)
    }

    fn failed(&mut self, address: IpAddr, email: &str) {
        let now = Instant::now();
        self.failures
            .retain(|_, (_, last, _)| now.duration_since(*last) <= Duration::from_secs(1800));
        for key in Self::keys(address, email) {
            let (count, last, until) = self.failures.entry(key).or_insert((0, now, now));
            *count = (*count + 1).min(15);
            *last = now;
            if *count >= 5 {
                *until = now + Duration::from_secs((1 << (*count - 5)).min(900));
            }
        }
    }
}
