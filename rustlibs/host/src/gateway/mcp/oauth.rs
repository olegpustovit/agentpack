// The OAuth authorization server in front of /mcp: metadata (RFC 8414, RFC 9728), dynamic
// client registration, PKCE authorization codes, rotating refresh tokens and revocation.
// Mirrors internal/gateway/mcp/oauth.go and oauth_store.go.
use super::super::*;
use crate::state::take_cell;
use base64::{engine::general_purpose, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime};

const GRANT: Failure = (400, "invalid OAuth grant");
const FORM_LIMIT: u64 = 16384;

#[derive(Default)]
pub(in crate::gateway) struct Limits {
    pub(super) code: std::sync::Arc<super::code::Engine>,
    pub(super) active: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) subscriptions: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    window: Window,
    fetches: Window,
    metadata: HashMap<String, (Client, Instant)>,
}

// network.ClientWindow: one-minute windows per client, with a ceiling across all clients.
#[derive(Default)]
struct Window {
    reset: Option<Instant>,
    total: usize,
    counts: HashMap<String, usize>,
}

impl Window {
    fn take(&mut self, now: Instant, client: &str, per_client: usize, ceiling: usize) -> Duration {
        if self.reset.is_none_or(|reset| now >= reset) {
            *self = Self {
                reset: Some(now + Duration::from_secs(60)),
                ..Self::default()
            };
        }
        let count = self.counts.entry(client.to_owned()).or_default();
        if *count >= per_client || self.total >= ceiling {
            return self.reset.unwrap() - now;
        }
        *count += 1;
        self.total += 1;
        Duration::ZERO
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Client {
    #[serde(default, deserialize_with = "nullable")]
    redirect_uris: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    client_name: String,
    #[serde(
        rename = "token_endpoint_auth_method",
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "nullable"
    )]
    token_auth: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "nullable"
    )]
    grant_types: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "nullable"
    )]
    response_types: Vec<String>,
}

// Go leaves a field untouched when its JSON value is null.
fn nullable<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Default)]
struct Record {
    kind: String,
    expires: i64,
    client_id: String,
    redirect: String,
    challenge: String,
    resource: String,
    family: String,
    grant_expires: i64,
    query: String,
    session: String,
    email: String,
    session_epoch: i64,
    client: Option<Client>,
}

fn now_ns() -> i128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i128)
}

fn key(secret: &str) -> Vec<u8> {
    text_param(&hex(&Sha256::digest(secret.as_bytes())))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn random_token() -> Result<String, Failure> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| UNAVAILABLE)?;
    Ok(hex(&random))
}

fn db<T>(result: Result<T, String>) -> Result<T, Failure> {
    result.map_err(|_| UNAVAILABLE)
}

fn get(db_handle: &mut Handle, secret: &str) -> Result<Record, Failure> {
    if secret.is_empty() || secret.len() > 256 {
        return Err(GRANT);
    }
    let key = key(secret);
    let mut found = None;
    db(bound_rows(db_handle, DB_PREPARE, b"SELECT kind, expires_at, client_id, redirect_uri, challenge, resource, family, grant_expires_at, query, session, email, session_epoch FROM oauth_tokens WHERE secret_hash = ?", &[&key], 12, |row| {
        found = Some(Record {
            kind: db_string(row)?,
            expires: signed(row)?,
            client_id: db_string(row)?,
            redirect: db_string(row)?,
            challenge: db_string(row)?,
            resource: db_string(row)?,
            family: db_string(row)?,
            grant_expires: signed(row)?,
            query: db_string(row)?,
            session: db_string(row)?,
            email: db_string(row)?,
            session_epoch: signed(row)?,
            client: None,
        });
        Ok(())
    }))?;
    if let Some(record) = found {
        if now_ns() >= i128::from(record.expires) * 1_000_000 {
            return Err(GRANT);
        }
        return Ok(record);
    }
    let mut metadata = None;
    db(bound_rows(
        db_handle,
        DB_PREPARE,
        b"SELECT metadata FROM oauth_clients WHERE secret_hash = ?",
        &[&key],
        1,
        |row| {
            metadata = Some(db_string(row)?);
            Ok(())
        },
    ))?;
    let client = metadata
        .and_then(|data| serde_json::from_str::<Option<Client>>(&data).ok().flatten())
        .ok_or(GRANT)?;
    Ok(Record {
        kind: "client".into(),
        client: Some(client),
        ..Record::default()
    })
}

fn signed(row: &mut &[u8]) -> Result<i64, String> {
    Ok(i64::from_le_bytes(take_cell(row, 1)?))
}

fn put(db: &mut Handle, secret: &str, record: &Record) -> Result<(), Failure> {
    let key = key(secret);
    if record.kind == "client" {
        let data = serde_json::to_string(record.client.as_ref().ok_or(UNAVAILABLE)?)
            .map_err(|_| UNAVAILABLE)?;
        return exec(db, &[b"INSERT INTO oauth_clients(secret_hash, metadata) VALUES (?, ?) ON CONFLICT(secret_hash) DO UPDATE SET metadata = excluded.metadata", &key, &text_param(&saved_sessions::escape_json(&data))]);
    }
    exec(db, &[b"INSERT INTO oauth_tokens(secret_hash, kind, expires_at, client_id, redirect_uri, challenge, resource, family, grant_expires_at, query, session, email, session_epoch)
 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
 ON CONFLICT(secret_hash) DO UPDATE SET kind=excluded.kind, expires_at=excluded.expires_at, client_id=excluded.client_id, redirect_uri=excluded.redirect_uri, challenge=excluded.challenge, resource=excluded.resource, family=excluded.family, grant_expires_at=excluded.grant_expires_at, query=excluded.query, session=excluded.session, email=excluded.email, session_epoch=excluded.session_epoch",
        &key, &text_param(&record.kind), &integer(record.expires), &text_param(&record.client_id), &text_param(&record.redirect),
        &text_param(&record.challenge), &text_param(&record.resource), &text_param(&record.family), &integer(record.grant_expires),
        &text_param(&record.query), &text_param(&record.session), &text_param(&record.email), &integer(record.session_epoch)])
}

fn prune(db: &mut Handle) -> Result<(), Failure> {
    exec(
        db,
        &[
            b"DELETE FROM oauth_tokens WHERE expires_at <= ?",
            &integer(now_ms()?),
        ],
    )?;
    let count = db_count(
        db,
        b"SELECT (SELECT count(*) FROM oauth_clients) + (SELECT count(*) FROM oauth_tokens)",
        &[],
    )?;
    if count >= 8192 {
        return Err(UNAVAILABLE); // OAuth credential limit reached
    }
    Ok(())
}

fn db_count(db: &mut Handle, sql: &[u8], params: &[&[u8]]) -> Result<i64, Failure> {
    integer_query(db, sql, params)
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)
}

fn account_valid(db: &mut Handle, record: &Record) -> Result<(), Failure> {
    let valid = db_count(db, b"SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND disabled=0 AND sessions_valid_after=?)", &[&text_param(&record.email), &integer(record.session_epoch)])?;
    if valid != 1 {
        return Err(GRANT);
    }
    Ok(())
}

fn revoke_family(db: &mut Handle, family: &str) -> Result<(), Failure> {
    if family.is_empty() {
        return Ok(());
    }
    exec(
        db,
        &[
            b"DELETE FROM oauth_tokens WHERE family = ?",
            &text_param(family),
        ],
    )
}

// A transaction whose closure tells a refused grant (GRANT) from a failure (anything else).
fn grant_tx<T>(
    g: &mut Gateway,
    write: bool,
    action: impl FnOnce(&mut Handle) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let mut refused = false;
    let result = transaction(g.db, write, |db| {
        action(db).inspect_err(|e| refused = *e == GRANT)
    });
    result.map_err(|e| if refused { GRANT } else { e })
}

// The origin the request addressed: loopback, or the public origin while it is on.
pub(in crate::gateway) fn base_url(g: &Gateway, request: &Request) -> String {
    if request.secure {
        g.mesh.public.origin.clone()
    } else {
        g.origin.to_owned()
    }
}

pub(super) fn oauth_error(status: u16, code: &str) -> Reply {
    add(
        json_response(format!("{{\"error\":\"{code}\"}}\n")),
        "Cache-Control",
        "no-store",
    )
    .with_status_code(status)
}

fn go_json(value: &impl Serialize) -> Reply {
    let body = serde_json::to_string(value).unwrap_or_default();
    json_response(saved_sessions::escape_json(&body) + "\n")
}

// Every OAuth and metadata path but authorize answers CORS requests from any origin; authorize
// (and /mcp) refuse a foreign Origin instead. Go serves both before its own route mux.
fn cors(g: &Gateway, request: &Request, path: &str) -> Result<Option<Reply>, Reply> {
    if path != "/oauth/authorize" {
        if *request.method() == Method::Options {
            return Ok(Some(with_cors(
                Response::from_data(Vec::new()).with_status_code(204),
            )));
        }
        return Ok(None);
    }
    match unique_header(request, "Origin") {
        Ok(None | Some("")) => Ok(None),
        Ok(Some(origin)) if origin == base_url(g, request) => Ok(None),
        _ => Err(oauth_error(403, "invalid_origin")),
    }
}

pub(super) fn with_cors(reply: Reply) -> Reply {
    let reply = add(reply, "Access-Control-Allow-Origin", "*");
    let reply = add(reply, "Access-Control-Allow-Methods", "GET, POST, OPTIONS");
    add(
        reply,
        "Access-Control-Allow-Headers",
        "Content-Type, Authorization",
    )
}

fn serve(
    g: &mut Gateway,
    request: &mut Request,
    path: &str,
    handler: impl FnOnce(&mut Gateway, &mut Request) -> Result<Reply, Failure>,
) -> Result<Reply, Failure> {
    let reply = match cors(g, request, path) {
        Err(reply) | Ok(Some(reply)) => return Ok(reply),
        Ok(None) => handler(g, request)?,
    };
    Ok(if path == "/oauth/authorize" {
        reply
    } else {
        with_cors(reply)
    })
}

fn path(request: &Request) -> &str {
    request.url().split('?').next().unwrap_or_default()
}

// Methods and paths the Go OAuth mux does not register: 405 with Allow, or its 404 page.
pub(in crate::gateway) fn fallback(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    let target = path(request).to_owned();
    serve(g, request, &target, |_, request| {
        let allow = match path(request) {
            "/.well-known/oauth-authorization-server"
            | "/.well-known/oauth-authorization-server/mcp"
            | "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp" => "GET, HEAD",
            "/oauth/authorize" => "GET, HEAD, POST",
            "/oauth/register" | "/oauth/token" | "/oauth/revoke" => "POST",
            _ => return Ok(error(404, "404 page not found")),
        };
        Ok(add(error(405, "Method Not Allowed"), "Allow", allow))
    })
}

pub(in crate::gateway) fn metadata(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let target = path(request).to_owned();
    let authorization = call.route.pattern.contains("authorization-server");
    serve(g, request, &target, move |g, request| {
        let b = base_url(g, request);
        Ok(go_json(&if authorization {
            serde_json::json!({"authorization_endpoint": format!("{b}/oauth/authorize"), "client_id_metadata_document_supported": true, "code_challenge_methods_supported": ["S256"], "grant_types_supported": ["authorization_code", "refresh_token"], "issuer": b, "registration_endpoint": format!("{b}/oauth/register"), "response_types_supported": ["code"], "revocation_endpoint": format!("{b}/oauth/revoke"), "scopes_supported": ["agentpack", "offline_access"], "token_endpoint": format!("{b}/oauth/token"), "token_endpoint_auth_methods_supported": ["none"]})
        } else {
            protected_resource(&b)
        }))
    })
}

// ProtectedResourceMetadata: the RFC 9728 document for the MCP endpoint at base.
pub(super) fn protected_resource(base: &str) -> Value {
    serde_json::json!({"authorization_servers": [base], "bearer_methods_supported": ["header"], "resource": format!("{base}/mcp"), "resource_name": "Agentpack", "scopes_supported": ["agentpack"]})
}

// Each client address may make 120 OAuth requests a minute, and all of them together 1200.
fn limited(g: &mut Gateway, request: &Request) -> Option<Reply> {
    let (address, local) = browser_auth::client_address(request);
    let ceiling = if local { usize::MAX } else { 1200 };
    let wait = g
        .mcp
        .window
        .take(Instant::now(), &address.to_string(), 120, ceiling);
    if wait.is_zero() {
        return None;
    }
    let seconds = (wait.as_nanos().div_ceil(1_000_000_000) as u64).max(1);
    Some(add(
        oauth_error(429, "rate_limited"),
        "Retry-After",
        &seconds.to_string(),
    ))
}

fn read_limited(request: &mut Request) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    request
        .as_reader()
        .take(FORM_LIMIT + 1)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() as u64 <= FORM_LIMIT).then_some(data)
}

// url.ParseQuery: a semicolon or a bad escape is an error; the first value wins in Get.
pub(super) fn parse_query(query: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        if pair.contains(';') {
            return None;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((unescape(k)?, unescape(v)?));
    }
    Some(out)
}

fn unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(
                    u8::from_str_radix(hex, 16)
                        .ok()
                        .filter(|_| hex.bytes().all(|b| b.is_ascii_hexdigit()))?,
                );
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn value<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
}

// url.QueryEscape.
fn query_escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// r.ParseForm for a POST: only a urlencoded body fills PostForm.
fn post_form(request: &mut Request) -> Option<Vec<(String, String)>> {
    let content_type = unique_header(request, "Content-Type")
        .ok()
        .flatten()
        .unwrap_or("")
        .to_owned();
    let data = read_limited(request)?;
    let media = content_type.split(';').next().unwrap_or("").trim();
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return Some(Vec::new());
    }
    parse_query(std::str::from_utf8(&data).ok()?)
}

fn valid_redirect(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    raw.len() <= 2048
        && u.username().is_empty()
        && u.password().is_none()
        && u.fragment().is_none_or(str::is_empty)
        && u.host_str().is_some_and(|h| !h.is_empty())
        && (u.scheme() == "https"
            || u.scheme() == "http"
                && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

// A registered redirect matches exactly, or a loopback one on any port (RFC 8252 §7.3).
fn redirect_registered(registered: &[String], redirect: &str) -> bool {
    if registered.iter().any(|r| r == redirect) {
        return true;
    }
    let Ok(u) = url::Url::parse(redirect) else {
        return false;
    };
    if !valid_redirect(redirect) || u.scheme() != "http" {
        return false;
    }
    registered
        .iter()
        .filter_map(|raw| url::Url::parse(raw).ok())
        .any(|known| {
            known.scheme() == "http"
                && known.host_str() == u.host_str()
                && known.path() == u.path()
                && known.query() == u.query()
        })
}

fn valid_scope(scope: &str) -> bool {
    scope
        .split_whitespace()
        .all(|item| item == "agentpack" || item == "offline_access")
}

// normalizeClient makes registered or published metadata a public client.
fn normalize(client: &mut Client) -> Option<&'static str> {
    if client.redirect_uris.is_empty()
        || client.redirect_uris.len() > 10
        || client.client_name.len() > 100
    {
        return Some("invalid_client_metadata");
    }
    if !client.redirect_uris.iter().all(|uri| valid_redirect(uri)) {
        return Some("invalid_redirect_uri");
    }
    if client
        .grant_types
        .iter()
        .any(|g| g != "authorization_code" && g != "refresh_token")
        || client.response_types.iter().any(|r| r != "code")
    {
        return Some("invalid_client_metadata");
    }
    client.token_auth = "none".into();
    client.grant_types = vec!["authorization_code".into(), "refresh_token".into()];
    client.response_types = vec!["code".into()];
    None
}

pub(in crate::gateway) fn register(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    serve(g, request, "/oauth/register", |g, request| {
        if let Some(reply) = limited(g, request) {
            return Ok(reply);
        }
        let mut stream = read_limited(request).map(|data| {
            let mut values =
                serde_json::Deserializer::from_slice(&data).into_iter::<Option<Client>>();
            match (values.next(), values.next()) {
                (Some(Ok(client)), None) => Some(client.unwrap_or_default()),
                _ => None,
            }
        });
        let Some(Some(mut client)) = stream.take() else {
            return Ok(oauth_error(400, "invalid_client_metadata"));
        };
        if let Some(problem) = normalize(&mut client) {
            return Ok(oauth_error(400, problem));
        }
        let id = random_token()?;
        let record = Record {
            kind: "client".into(),
            client: Some(client.clone()),
            ..Record::default()
        };
        if transaction(g.db, true, |db| {
            prune(db)?;
            put(db, &id, &record)
        })
        .is_err()
        {
            return Ok(oauth_error(503, "registration_unavailable"));
        }
        #[derive(Serialize)]
        struct Registered<'a> {
            client_id: &'a str,
            #[serde(flatten)]
            client: &'a Client,
        }
        Ok(go_json(&Registered {
            client_id: &id,
            client: &client,
        })
        .with_status_code(201))
    })
}

const CONSENT_STYLE: &str = "
  body { margin: 0; font: 1rem/1.5 system-ui, sans-serif; }
  main { box-sizing: border-box; max-width: 38rem; margin: 2rem auto; padding: 0 1.25rem; overflow-wrap: anywhere; }
  h1 { font-size: 1.5rem; line-height: 1.25; }
  h2 { font-size: 1rem; }
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: .25rem 1rem; }
  dt { font-weight: 600; }
  dd { margin: 0; }
  ul { padding-inline-start: 1.25rem; }
  li + li { margin-block-start: .25rem; }
  form { display: flex; flex-wrap: wrap; gap: .5rem; }
  button { min-height: 2.75rem; padding-inline: 1rem; font: inherit; }
";

#[derive(Default)]
struct Consent<'a> {
    name: &'a str,
    callback_host: &'a str,
    gateway: &'a str,
    email: &'a str,
    action: &'a str,
    token: &'a str,
}

// html/template's escaping of text and attribute values.
pub(in crate::gateway) fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '"' => out.push_str("&#34;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '+' => out.push_str("&#43;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

// html/template's URL normalizer for a URL attribute, before attribute escaping.
fn url_attribute(url: &str) -> String {
    let mut out = String::new();
    for b in url.bytes() {
        match b {
            b'!' | b'#' | b'$' | b'&' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?'
            | b'@' | b'[' | b']' | b'-' | b'.' | b'_' | b'~' | b'%' => out.push(b as char),
            b if b.is_ascii_alphanumeric() => out.push(b as char),
            b => out.push_str(&format!("%{b:02x}")),
        }
    }
    html(&out)
}

fn render_consent(status: u16, page: Consent) -> Reply {
    let title = if page.token.is_empty() {
        "Restart authorization"
    } else {
        "Connect to Agentpack"
    };
    let action = url_attribute(page.action);
    let body = if page.token.is_empty() {
        format!(
            "
  <h1>Authorization request expired or already used</h1>
  <p>Restart to review the connection and decide whether to allow access.</p>
  <p><a href=\"{action}\">Restart authorization</a></p>
"
        )
    } else {
        let (name, host, gateway, email, token) = (
            html(page.name),
            html(page.callback_host),
            html(page.gateway),
            html(page.email),
            html(page.token),
        );
        format!("
  <h1>Connect <bdi>{name}</bdi> to Agentpack</h1>
  <dl>
    <dt>Callback host</dt><dd><bdi>{host}</bdi></dd>
    <dt>Gateway</dt><dd><bdi>{gateway}</bdi></dd>
    <dt>Signed-in account</dt><dd><bdi>{email}</bdi></dd>
  </dl>
  <h2>What this connection allows</h2>
  <ul>
    <li>Read sessions, including chat history and terminal output.</li>
    <li>Send messages and type into terminals when control is released.</li>
    <li>Start and stop sessions on connected machines.</li>
    <li>Install packages on connected machines and restart affected agents.</li>
  </ul>
  <p>In <a href=\"agentpack://system/settings\">Settings › General</a>, choose <strong>Sign out everywhere</strong> to revoke access for all connected assistants and sign out all browsers for this account.</p>
  <form method=\"post\" action=\"{action}\">
    <input type=\"hidden\" name=\"consent\" value=\"{token}\">
    <button type=\"submit\" name=\"decision\" value=\"deny\">Cancel</button>
    <button type=\"submit\" name=\"decision\" value=\"allow\">Allow access</button>
  </form>
")
    };
    let style = general_purpose::STANDARD.encode(Sha256::digest(CONSENT_STYLE.as_bytes()));
    html_page(
        status,
        title,
        &body,
        &format!(
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; style-src 'sha256-{style}'"
    ),
    )
}

pub(in crate::gateway) fn html_page(status: u16, title: &str, body: &str, csp: &str) -> Reply {
    let title = html(title);
    let page = format!(
        "<!doctype html>
<html lang=\"en\">
<head>
  <meta charset=\"utf-8\">
  <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">
  <meta name=\"color-scheme\" content=\"light dark\">
  <title>{title}</title>
  <style>{CONSENT_STYLE}</style>
</head>
<body>
<main>
{body}
</main>
</body>
</html>"
    );
    let reply = add(
        Response::from_data(page.into_bytes()).with_status_code(status),
        "Content-Type",
        "text/html; charset=utf-8",
    );
    let reply = add(reply, "Cache-Control", "no-store");
    // Browsers send Origin: null for form posts under no-referrer.
    let reply = add(reply, "Referrer-Policy", "same-origin");
    add(reply, "Content-Security-Policy", csp)
}

fn safe_return_to(value: &str) -> Option<String> {
    let path = value.split(['?', '#']).next()?;
    if !path.starts_with('/') || path.starts_with("//") || path.contains('\\') {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") {
        return None;
    }
    let base = url::Url::parse("http://localhost").ok()?;
    let parsed = base.join(value).ok()?;
    if parsed.origin() != base.origin() || parsed.path() != path {
        return None;
    }
    if !matches!(path, "/" | "/oauth/authorize")
        && !matches!(
            path.split('/').nth(1),
            Some("sessions" | "library" | "machines" | "usage" | "limits" | "settings" | "system")
        )
    {
        return None;
    }
    Some(parsed[url::Position::BeforePath..].to_owned())
}

fn oauth_return_to(value: &str) -> Option<String> {
    let target = safe_return_to(value)?;
    (target.split(['?', '#']).next() == Some("/oauth/authorize")).then_some(target)
}

fn render_login(target: &str, status: u16, message: &str) -> Reply {
    let target = html(target);
    let message = html(message);
    let body = format!(
        r#"
  <h1>Sign in to Agentpack</h1>
  <p>{message}</p>
  <form method="post" action="/login">
    <input type="hidden" name="return_to" value="{target}">
    <label>Email <input type="email" name="email" autocomplete="username" required></label>
    <label>Password <input type="password" name="password" autocomplete="current-password" required></label>
    <button type="submit">Sign in</button>
  </form>
"#
    );
    html_page(status, "Sign in to Agentpack", &body,
        "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'")
}

pub(in crate::gateway) fn login(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    const INVALID_TARGET: Failure = (400, "invalid login return path");
    if request.method() != &Method::Post {
        return match call.arg("return_to").and_then(oauth_return_to) {
            Some(target) => Ok(render_login(
                &target,
                200,
                "Sign in to continue to authorization.",
            )),
            None => web_unavailable(g, request, call),
        };
    }
    let form = post_form(request).ok_or((400, "invalid request"))?;
    let target = oauth_return_to(value(&form, "return_to")).ok_or(INVALID_TARGET)?;
    match browser_auth::login_credentials(
        g.db,
        request,
        &mut g.login_limits,
        value(&form, "email"),
        value(&form, "password"),
        false,
    ) {
        Ok(reply) if reply.status_code().0 == 200 => {
            let cookie = reply
                .headers()
                .iter()
                .find(|h| h.field.equiv("Set-Cookie"))
                .ok_or(UNAVAILABLE)?;
            Ok(see_other(request, &target).with_header(cookie.clone()))
        }
        Ok(reply) => {
            let mut page = render_login(
                &target,
                reply.status_code().0,
                "Too many attempts. Try again later.",
            );
            if let Some(retry) = reply
                .headers()
                .iter()
                .find(|h| h.field.equiv("Retry-After"))
            {
                page = page.with_header(retry.clone());
            }
            Ok(page)
        }
        Err((status, message)) => Ok(render_login(&target, status, message)),
    }
}

// http.Redirect with 303 See Other.
fn see_other(request: &Request, location: &str) -> Reply {
    let mut escaped = String::new();
    for b in location.bytes() {
        if b >= 0x80 {
            escaped.push_str(&format!("%{b:02x}"));
        } else {
            escaped.push(b as char);
        }
    }
    let get = *request.method() == Method::Get;
    let body = if get {
        format!(
            "<a href=\"{}\">See Other</a>.\n\n",
            go_html_escape(&escaped)
        )
    } else {
        String::new()
    };
    let reply = add(
        Response::from_data(body.into_bytes()).with_status_code(303),
        "Location",
        &escaped,
    );
    if get || *request.method() == Method::Head {
        return add(reply, "Content-Type", "text/html; charset=utf-8");
    }
    reply
}

// net/http's htmlEscape.
fn go_html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

// A redirect URI with state and code (or error) set, encoded like url.Values.
fn redirect_with(redirect: &str, set: [(&str, &str); 2]) -> String {
    let (base, query) = redirect.split_once('?').unwrap_or((redirect, ""));
    let mut values = parse_query(query).unwrap_or_default();
    for (name, _) in set {
        values.retain(|(k, _)| k != name);
    }
    values.extend(set.map(|(k, v)| (k.to_owned(), v.to_owned())));
    values.sort_by(|a, b| a.0.cmp(&b.0)); // stable: repeated keys keep their order
    let query: Vec<String> = values
        .iter()
        .map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v)))
        .collect();
    format!("{base}?{}", query.join("&"))
}

fn client_metadata_url(id: &str) -> bool {
    id.starts_with("https://")
}

pub(in crate::gateway) fn authorize(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    serve(g, request, "/oauth/authorize", authorize_request)
}

fn authorize_request(g: &mut Gateway, request: &mut Request) -> Result<Reply, Failure> {
    if let Some(reply) = limited(g, request) {
        return Ok(reply);
    }
    let raw_query = request
        .url()
        .split_once('?')
        .map_or("", |(_, q)| q)
        .to_owned();
    if raw_query.len() > 8192 {
        return Ok(oauth_error(400, "invalid_request"));
    }
    let query = parse_query(&raw_query).unwrap_or_default();
    let q = |name: &str| value(&query, name).to_owned();
    let client_id = q("client_id");
    let client = if client_metadata_url(&client_id) {
        client_metadata::fetch(g, &client_id)
    } else {
        grant_tx(g, false, |db| get(db, &client_id))
            .ok()
            .filter(|r| r.kind == "client")
            .and_then(|r| r.client)
    };
    let Some(client) = client else {
        return Ok(oauth_error(400, "invalid_client"));
    };
    let redirect = q("redirect_uri");
    let Some(redirect_url) = url::Url::parse(&redirect)
        .ok()
        .filter(|_| redirect_registered(&client.redirect_uris, &redirect))
    else {
        return Ok(oauth_error(400, "invalid_redirect_uri"));
    };
    let base = base_url(g, request);
    let resource = format!("{base}/mcp");
    let challenge = general_purpose::URL_SAFE_NO_PAD.decode(q("code_challenge"));
    if !challenge.is_ok_and(|c| c.len() == 32)
        || q("response_type") != "code"
        || q("code_challenge_method") != "S256"
        || !valid_scope(&q("scope"))
        || !q("resource").is_empty() && q("resource") != resource
    {
        return Ok(oauth_error(400, "invalid_request"));
    }
    let action = format!("/oauth/authorize?{raw_query}");
    let login = cookie(request).map(str::to_owned).filter(|_| {
        browser_auth::cookie_hash(request).is_some_and(|hash| {
            browser_auth::browser_session(g.db, &hash)
                .ok()
                .flatten()
                .is_some()
        })
    });
    let Some(login) = login else {
        return Ok(see_other(
            request,
            &format!("/login?return_to={}", query_escape(&action)),
        ));
    };
    let session_key = hex(&Sha256::digest(login.as_bytes()));
    let cookie_hash = browser_auth::cookie_hash(request).ok_or(LOGIN)?;
    if *request.method() != Method::Post {
        let token = random_token()?;
        let mut record = Record {
            kind: "consent".into(),
            session: session_key,
            query: raw_query.clone(),
            expires: now_ms()? + 10 * 60 * 1000,
            ..Record::default()
        };
        let saved = transaction(g.db, true, |db| {
            prune(db)?;
            let mut found = None;
            db_rows(db, b"SELECT s.email,u.sessions_valid_after FROM auth_sessions s JOIN users u ON u.email=s.email WHERE s.token_hash=? AND s.expires_at>? AND u.disabled=0 AND s.created_at>=u.sessions_valid_after AND s.session_epoch=u.sessions_valid_after", &[&cookie_hash, &integer(now_ms()?)], 2, |row| {
                found = Some((db_string(row)?, signed(row)?));
                Ok(())
            })?;
            (record.email, record.session_epoch) = found.ok_or(UNAVAILABLE)?;
            put(db, &token, &record)
        });
        if saved.is_err() {
            return Ok(oauth_error(503, "authorization_unavailable"));
        }
        let mut name = client.client_name.clone();
        if client_metadata_url(&client_id) {
            // A metadata document names itself; only its host is vouched for by HTTPS.
            if let Ok(parsed) = url::Url::parse(&client_id) {
                name = authority(&parsed);
            }
        }
        if name.is_empty() {
            name = "Your AI assistant".into();
        }
        let gateway = hostname::get()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Ok(render_consent(
            200,
            Consent {
                name: &name,
                callback_host: &authority(&redirect_url),
                gateway: &gateway,
                email: &record.email,
                action: &action,
                token: &token,
            },
        ));
    }
    if unique_header(request, "Origin").ok().flatten() != Some(base.as_str()) {
        return Ok(oauth_error(403, "invalid_origin"));
    }
    let Some(form) = post_form(request) else {
        return Ok(oauth_error(400, "invalid_request"));
    };
    let code = random_token()?;
    let allow = value(&form, "decision") == "allow";
    let consent_secret = value(&form, "consent").to_owned();
    let result = grant_tx(g, true, |db| {
        let consent = get(db, &consent_secret)?;
        if consent.kind != "consent" || consent.session != session_key || consent.query != raw_query
        {
            return Err(GRANT);
        }
        account_valid(db, &consent)?;
        exec(
            db,
            &[
                b"DELETE FROM oauth_tokens WHERE secret_hash = ?",
                &key(&consent_secret),
            ],
        )?;
        if !allow {
            return Ok(());
        }
        put(
            db,
            &code,
            &Record {
                kind: "code".into(),
                client_id: client_id.clone(),
                redirect: redirect.clone(),
                challenge: q("code_challenge"),
                resource: resource.clone(),
                expires: now_ms()? + 5 * 60 * 1000,
                email: consent.email,
                session_epoch: consent.session_epoch,
                ..Record::default()
            },
        )
    });
    match result {
        Err(GRANT) => {
            return Ok(render_consent(
                400,
                Consent {
                    action: &action,
                    ..Consent::default()
                },
            ));
        }
        Err(_) => {
            g.logs.hook.fail_msg("record OAuth consent failed");
            return Ok(oauth_error(400, "invalid_consent"));
        }
        Ok(()) => (),
    }
    let state = q("state");
    let location = redirect_with(
        &redirect,
        if allow {
            [("state", &state), ("code", &code)]
        } else {
            [("state", &state), ("error", "access_denied")]
        },
    );
    Ok(see_other(request, &location))
}

// url.URL.Host: the host and any port, as written.
fn authority(u: &url::Url) -> String {
    match (u.host_str(), u.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        _ => String::new(),
    }
}

fn db_rows(
    db: &mut Handle,
    sql: &[u8],
    params: &[&[u8]],
    columns: u32,
    row: impl FnMut(&mut &[u8]) -> Result<(), String>,
) -> Result<(), Failure> {
    bound_rows(db, DB_PREPARE, sql, params, columns, row).map_err(|_| UNAVAILABLE)
}

fn valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
}

pub(in crate::gateway) fn token(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    serve(g, request, "/oauth/token", token_request)
}

fn token_request(g: &mut Gateway, request: &mut Request) -> Result<Reply, Failure> {
    if let Some(reply) = limited(g, request) {
        return Ok(reply);
    }
    let authorization = unique_header(request, "Authorization")
        .ok()
        .flatten()
        .unwrap_or("")
        .to_owned();
    let Some(form) = post_form(request) else {
        return Ok(oauth_error(400, "invalid_request"));
    };
    let f = |name: &str| value(&form, name).to_owned();
    let resource = format!("{}/mcp", base_url(g, request));
    if !f("resource").is_empty() && f("resource") != resource {
        return Ok(oauth_error(400, "invalid_target"));
    }
    if !valid_scope(&f("scope")) {
        return Ok(oauth_error(400, "invalid_scope"));
    }
    if !f("client_secret").is_empty() || !authorization.is_empty() {
        return Ok(oauth_error(400, "invalid_client"));
    }
    let grant = f("grant_type");
    if grant != "authorization_code" && grant != "refresh_token" {
        return Ok(oauth_error(400, "unsupported_grant_type"));
    }
    let (access, refresh) = (random_token()?, random_token()?);
    let mut replayed = false;
    let mut expires_in = 3600;
    let result = grant_tx(g, true, |db| {
        // A metadata-document client was checked at authorization; its codes and tokens name it.
        if !client_metadata_url(&f("client_id")) && get(db, &f("client_id"))?.kind != "client" {
            return Err(GRANT);
        }
        let now = now_ns();
        let mut record;
        if grant == "authorization_code" {
            record = get(db, &f("code"))?;
            if record.kind != "code"
                || record.client_id != f("client_id")
                || record.redirect != f("redirect_uri")
                || !valid_verifier(&f("code_verifier"))
            {
                return Err(GRANT);
            }
            let hash = general_purpose::URL_SAFE_NO_PAD
                .encode(Sha256::digest(f("code_verifier").as_bytes()));
            if !bool::from(subtle::ConstantTimeEq::ct_eq(
                hash.as_bytes(),
                record.challenge.as_bytes(),
            )) {
                return Err(GRANT);
            }
            exec(
                db,
                &[
                    b"DELETE FROM oauth_tokens WHERE secret_hash = ?",
                    &key(&f("code")),
                ],
            )?;
            record.family = random_token()?;
            record.grant_expires = ms(now + 30 * 24 * 3600 * 1_000_000_000);
        } else {
            record = get(db, &f("refresh_token"))?;
            if record.client_id != f("client_id")
                || record.kind != "refresh" && record.kind != "spent"
            {
                return Err(GRANT);
            }
            if record.kind == "spent" {
                replayed = true;
                return revoke_family(db, &record.family);
            }
            record.kind = "spent".into();
            put(db, &f("refresh_token"), &record)?;
        }
        if record.resource != resource {
            return Err(GRANT);
        }
        account_valid(db, &record)?;
        prune(db)?;
        let mut access_expires = now + 3600 * 1_000_000_000;
        let grant_expires = i128::from(record.grant_expires) * 1_000_000;
        if access_expires > grant_expires {
            access_expires = grant_expires;
        }
        expires_in = ((access_expires - now_ns()) / 1_000_000_000).max(0) as i64;
        record.challenge.clear();
        record.kind = "access".into();
        record.expires = ms(access_expires);
        put(db, &access, &record)?;
        record.kind = "refresh".into();
        record.expires = record.grant_expires;
        put(db, &refresh, &record)
    });
    if result.is_err() || replayed {
        return Ok(oauth_error(400, "invalid_grant"));
    }
    Ok(go_json(
        &serde_json::json!({"access_token": access, "refresh_token": refresh, "token_type": "Bearer", "expires_in": expires_in, "scope": "agentpack"}),
    ))
}

fn ms(ns: i128) -> i64 {
    (ns / 1_000_000) as i64
}

pub(in crate::gateway) fn revoke(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    serve(g, request, "/oauth/revoke", |g, request| {
        if let Some(reply) = limited(g, request) {
            return Ok(reply);
        }
        let Some(form) = post_form(request) else {
            return Ok(oauth_error(400, "invalid_request"));
        };
        let result = transaction(g.db, true, |db| {
            let record = match get(db, value(&form, "token")) {
                Err(GRANT) => return Ok(()),
                result => result?,
            };
            let client = value(&form, "client_id");
            if !client.is_empty() && client != record.client_id {
                return Ok(());
            }
            revoke_family(db, &record.family)
        });
        if result.is_err() {
            return Ok(oauth_error(503, "revocation_unavailable"));
        }
        Ok(Response::from_data(Vec::new()))
    })
}

pub(super) struct Actor {
    pub email: String,
    pub incarnation: String,
}

// The account of a valid MCP access token, or None.
pub(super) fn authenticate(g: &mut Gateway, request: &Request) -> Option<Actor> {
    let token = unique_header(request, "Authorization")
        .ok()
        .flatten()?
        .strip_prefix("Bearer ")?
        .to_owned();
    let resource = format!("{}/mcp", base_url(g, request));
    let result = grant_tx(g, false, |db| {
        let record = get(db, &token)?;
        if record.kind != "access" || record.resource != resource {
            return Err(GRANT);
        }
        account_valid(db, &record)?;
        let mut incarnation = None;
        db_rows(
            db,
            b"SELECT incarnation FROM users WHERE email=?",
            &[&text_param(&record.email)],
            1,
            |row| {
                incarnation = Some(db_string(row)?);
                Ok(())
            },
        )?;
        Ok(Actor {
            incarnation: incarnation.ok_or(UNAVAILABLE)?,
            email: record.email,
        })
    });
    match result {
        Ok(actor) => Some(actor),
        Err(GRANT) => None,
        Err(_) => {
            g.logs.hook.fail_msg("authenticate MCP access token failed");
            None
        }
    }
}

#[path = "client_metadata.rs"]
mod client_metadata;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_safe_return_to_matches_browser_paths() {
        for path in [
            "/",
            "/sessions/local/chat?q=limits#reply",
            "/library/package/github.com/acme/tools?type=skill",
            "/machines/atlas",
            "/usage",
            "/system",
            "/limits",
            "/settings/account",
            "/oauth/authorize?x=1",
        ] {
            assert_eq!(safe_return_to(path).as_deref(), Some(path));
        }
        for path in [
            "",
            "//evil.example/oauth/authorize",
            "https://evil.example/oauth/authorize",
            "/\\evil.example/oauth/authorize",
            "http://localhost/sessions",
            "/login?return_to=/sessions",
            "/api/sessions",
            "/mcp",
            "/oauth/token",
            "/oauth/authorize/another",
            "/sessions-archive",
            "/sessions/..%2Fapi/status",
            "/%2f%2fevil.example/sessions",
            "/\t/evil.example/sessions",
            "/\t/[invalid-host",
            "javascript:alert(1)",
            "/oauth/authorize/../../settings",
        ] {
            assert_eq!(safe_return_to(path), None, "{path:?}");
        }
        assert_eq!(oauth_return_to("/sessions"), None);
    }

    #[test]
    fn redirects_follow_go() {
        assert!(valid_redirect("http://127.0.0.1:3000/cb"));
        assert!(valid_redirect("https://example.com/cb"));
        assert!(!valid_redirect("http://example.com/cb"));
        assert!(!valid_redirect("https://u:p@example.com/cb"));
        assert!(!valid_redirect("https://example.com/cb#x"));
        let registered = ["http://localhost:1/cb?a=1".to_owned()];
        assert!(redirect_registered(
            &registered,
            "http://localhost:9/cb?a=1"
        ));
        assert!(!redirect_registered(
            &registered,
            "http://localhost:9/other?a=1"
        ));
        assert_eq!(
            redirect_with(
                "http://localhost/cb?z=1&state=old",
                [("state", "a b"), ("code", "c*~")]
            ),
            "http://localhost/cb?code=c%2A~&state=a+b&z=1"
        );
        assert_eq!(
            url_attribute("/oauth/authorize?a=1&b=x y+\""),
            "/oauth/authorize?a=1&amp;b=x%20y&#43;%22"
        );
        assert_eq!(parse_query("a=1;b=2"), None);
        assert_eq!(parse_query("a=%zz"), None);
        let mut window = Window::default();
        let now = Instant::now();
        assert!(window.take(now, "a", 1, 2).is_zero());
        assert!(!window.take(now, "a", 1, 2).is_zero());
        assert!(window.take(now, "b", 1, 2).is_zero());
        assert!(!window.take(now, "c", 1, 2).is_zero());
    }
}
