use super::*;
use credentials::git_identities::{deliver_git_identity, load_identities, load_identity};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use zeroize::Zeroizing;

const MAX_PAGES: usize = 5;
const MAX_ENTRIES: usize = 256;
const NOT_AVAILABLE: Failure = (404, "git identity unavailable");
const NO_TOKEN: Failure = (400, "git identity has no GitHub token");
pub(super) const INVALID_REPO: Failure = (400, "valid owner and repository name are required");

static ACTIVE: LazyLock<Arc<std::sync::atomic::AtomicUsize>> = LazyLock::new(Default::default);
type CacheKey = (String, [u8; 32], String, String);
type Cache = Mutex<BTreeMap<CacheKey, (Instant, Value)>>;
static OWNERS: Cache = Mutex::new(BTreeMap::new());
static REPOS: Cache = Mutex::new(BTreeMap::new());

pub(super) fn valid_repo(owner: &str, name: &str) -> bool {
    owner.len() <= 39
        && owner
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(name, "" | "." | "..")
        && !name.starts_with('-')
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn identity_token(
    g: &mut Gateway,
    email: &str,
    id: &str,
) -> Result<Zeroizing<String>, Failure> {
    if id.is_empty() {
        return Err((400, "account is required"));
    }
    let row = load_identity(g.db, email, id)?.ok_or(NOT_AVAILABLE)?;
    let secret = deliver_git_identity(g.archive.home, &mut g.credentials.codec().ok(), &row)
        .map_err(|_| UNAVAILABLE)?;
    if !valid_token(&secret.gh_token) {
        return Err(NO_TOKEN);
    }
    Ok(secret.gh_token)
}

fn valid_token(token: &str) -> bool {
    !token.is_empty() && !token.contains(['\n', '\r', '\0'])
}

struct Client {
    agent: ureq::Agent,
    base: String,
    deadline: Instant,
    trace: Arc<Mutex<obs::Event>>,
}

impl Client {
    fn new(trace: Arc<Mutex<obs::Event>>, budget: Duration) -> Self {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .redirect_auth_headers(ureq::config::RedirectAuthHeaders::SameHost)
                .build(),
        );
        let base = std::env::var("AGENTPACK_GITHUB_API_URL")
            .unwrap_or_else(|_| "https://api.github.com".into());
        Self {
            agent,
            base: base.trim_end_matches('/').into(),
            deadline: Instant::now() + budget,
            trace,
        }
    }

    fn get(&self, token: &str, path: &str, op: &str) -> Result<(Value, bool), Reply> {
        let timeout = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(15));
        let transport = || {
            self.trace
                .lock()
                .unwrap()
                .fail(&format!("GitHub could not {op}"));
            error(500, "gateway operation failed")
        };
        let authorization = Zeroizing::new(format!("Bearer {token}"));
        let mut response = self
            .agent
            .get(format!("{}{path}", self.base))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("User-Agent", "agentpack")
            .header("Authorization", authorization.as_str())
            .config()
            .timeout_global(Some(timeout))
            .build()
            .call()
            .map_err(|_| transport())?;
        let status = response.status().as_u16();
        let next = response
            .headers()
            .get_all("Link")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|part| {
                part.split(';')
                    .skip(1)
                    .filter_map(|p| p.trim().split_once('='))
                    .any(|(key, val)| {
                        key.trim().eq_ignore_ascii_case("rel")
                            && val.trim().trim_matches('"') == "next"
                    })
            });
        let bytes = response
            .body_mut()
            .with_config()
            .limit(4 << 20)
            .read_to_vec()
            .map_err(|_| transport())?;
        let body = serde_json::from_slice::<Value>(&bytes);
        if status >= 400 {
            let raw = body
                .as_ref()
                .ok()
                .and_then(|b| b["message"].as_str())
                .unwrap_or_default()
                .trim();
            let message: String = obs::redact_text(&raw.replace(token, "[redacted]"))
                .chars()
                .take(200)
                .collect();
            self.trace
                .lock()
                .unwrap()
                .fail(&format!("GitHub could not {op} ({status})"));
            let info = if message.is_empty() {
                status.to_string()
            } else {
                format!("{status}: {message}")
            };
            return Err(error(
                if status == 404 { 404 } else { 502 },
                &format!("GitHub could not {op} ({info})"),
            ));
        }
        Ok((body.map_err(|_| transport())?, next))
    }
}

fn cache_hit(cache: &Cache, key: &CacheKey, now: Instant) -> Option<Value> {
    cache
        .lock()
        .unwrap()
        .get(key)
        .filter(|(until, _)| now < *until)
        .map(|(_, v)| v.clone())
}

fn cache_put(cache: &Cache, key: CacheKey, now: Instant, ttl: Duration, value: &Value) {
    let mut cache = cache.lock().unwrap();
    cache.retain(|_, (until, _)| now < *until);
    if cache.len() < MAX_ENTRIES {
        cache.insert(key, (now + ttl, value.clone()));
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The logins and organizations an earlier read listed for these identities, without asking GitHub.
pub(in crate::gateway) fn cached_owners(ids: &[String]) -> Vec<String> {
    OWNERS
        .lock()
        .unwrap()
        .iter()
        .filter(|(key, _)| ids.contains(&key.0))
        .flat_map(|(_, (_, value))| value["owners"].as_array().into_iter().flatten())
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect()
}

fn owners(client: &Client, id: String, login: String, token: &str) -> Value {
    let now = Instant::now();
    let key = (
        id,
        Sha256::digest(token).into(),
        String::new(),
        String::new(),
    );
    if let Some(value) = cache_hit(&OWNERS, &key, now) {
        return value;
    }
    let login = if login.is_empty() {
        client
            .get(token, "/user", "read the GitHub user")
            .ok()
            .map_or_else(String::new, |(user, _)| text(&user, "login").to_owned())
    } else {
        login
    };
    let mut owners = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |name: &str| {
        if !name.is_empty() && seen.insert(name.to_lowercase()) {
            owners.push(name.to_owned());
        }
    };
    push(&login);
    let mut cache = true;
    for page in 1..=MAX_PAGES {
        match client.get(
            token,
            &format!("/user/orgs?per_page=100&page={page}"),
            "list GitHub organizations",
        ) {
            Ok((body, next)) => {
                for org in body.as_array().into_iter().flatten() {
                    push(text(org, "login"));
                }
                if !next {
                    break;
                }
            }
            Err(_) => {
                cache = false;
                break;
            }
        }
    }
    let result = serde_json::json!({"login": login, "owners": owners});
    if cache {
        cache_put(&OWNERS, key, now, Duration::from_secs(600), &result);
    }
    result
}

pub(in crate::gateway) fn organization_token(
    trace: Arc<Mutex<obs::Event>>,
    owner: &str,
    mut identities: Vec<(String, String, Zeroizing<String>)>,
) -> Option<Zeroizing<String>> {
    let client = Client::new(trace, Duration::from_secs(2));
    let mut matched = None;
    for (offset, batch) in identities.chunks(4).enumerate() {
        if Instant::now() >= client.deadline {
            break;
        }
        let results = std::thread::scope(|scope| {
            let client = &client;
            let jobs: Vec<_> = batch
                .iter()
                .map(|(id, login, token)| {
                    scope.spawn(move || {
                        owners(client, id.clone(), login.clone(), token)["owners"]
                            .as_array()
                            .is_some_and(|names| {
                                names.iter().any(|name| {
                                    name.as_str()
                                        .is_some_and(|name| name.eq_ignore_ascii_case(owner))
                                })
                            })
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<Vec<_>>()
        });
        for (index, found) in results.into_iter().enumerate() {
            if found && matched.replace(offset * 4 + index).is_some() {
                return None;
            }
        }
    }
    matched.map(|index| identities.swap_remove(index).2)
}

fn repos(
    client: &Client,
    id: String,
    token: &str,
    query: String,
    cursor: String,
    page: usize,
) -> Result<Value, Reply> {
    let now = Instant::now();
    let needle = query.to_lowercase();
    let key = (id, Sha256::digest(token).into(), query, cursor);
    if let Some(value) = cache_hit(&REPOS, &key, now) {
        return Ok(value);
    }
    let mut repos = Vec::new();
    let mut next = String::new();
    let pages = if needle.is_empty() { 1 } else { MAX_PAGES };
    for page in page..page + pages {
        let (body, more) = client.get(token, &format!("/user/repos?sort=pushed&direction=desc&per_page=100&page={page}&affiliation=owner,collaborator,organization_member"), "list GitHub repositories")?;
        for item in body.as_array().into_iter().flatten() {
            let owner = text(&item["owner"], "login");
            let name = text(item, "name");
            if !needle.is_empty() && !format!("{owner}/{name}").to_lowercase().contains(&needle) {
                continue;
            }
            repos.push(serde_json::json!({
                "owner": owner, "name": name, "private": item["private"] == true,
                "default_branch": text(item, "default_branch"), "clone_url": text(item, "clone_url"),
                "pushed_at": text(item, "pushed_at"),
            }));
        }
        if !more {
            next.clear();
            break;
        }
        next = (page + 1).to_string();
        if repos.len() >= 50 {
            break;
        }
    }
    let result = serde_json::json!({"repos": repos, "next": next});
    cache_put(&REPOS, key, now, Duration::from_secs(60), &result);
    Ok(result)
}

fn branches(client: &Client, token: &str, repo: &str) -> Result<Value, Reply> {
    let (meta, _) = client.get(token, repo, "read repository metadata")?;
    let default = text(&meta, "default_branch");
    let mut branches = Vec::new();
    let mut seen = BTreeSet::new();
    for page in 1..=MAX_PAGES {
        let (body, next) = client.get(
            token,
            &format!("{repo}/branches?per_page=100&page={page}"),
            "list repository branches",
        )?;
        for item in body.as_array().into_iter().flatten() {
            let name = text(item, "name");
            if !name.is_empty() && seen.insert(name.to_owned()) {
                branches.push(name.to_owned());
            }
        }
        if !next {
            break;
        }
    }
    if let Some(index) = branches.iter().position(|name| name == default) {
        branches.swap(0, index);
    }
    Ok(serde_json::json!({"branches": branches, "default_branch": default}))
}

pub(in crate::gateway) fn serve(g: &mut Gateway, request: Request, call: &Call) {
    let result = prepare(g, call);
    let work = match result {
        Ok(work) => work,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(&ACTIVE, 16) else {
        return call.finish(request, Err((503, "GitHub gateway is busy")));
    };
    let trace = g.logs.hook.current.borrow().clone();
    let _ = std::thread::Builder::new()
        .name("github".into())
        .spawn(move || {
            let _slot = slot;
            let client = Client::new(trace, Duration::from_secs(60));
            let reply = match work(&client) {
                Ok(value) => http::conditional(
                    &request,
                    json_response(saved_sessions::escape_json(&value.to_string()) + "\n"),
                ),
                Err(reply) => reply,
            };
            http::respond(request, reply);
        });
}

type Work = Box<dyn FnOnce(&Client) -> Result<Value, Reply> + Send>;

fn prepare(g: &mut Gateway, call: &Call) -> Result<Work, Failure> {
    let account = account(g.db, call)?;
    if account.email.is_empty() || call.actor.is_some() {
        return Err((403, "an enabled account is required for GitHub access"));
    }
    if call.route.pattern == "GET /api/github/accounts" {
        let mut codec = g.credentials.codec().ok();
        let mut rows = Vec::new();
        for row in load_identities(g.db, &account.email)? {
            let secret =
                deliver_git_identity(g.archive.home, &mut codec, &row).map_err(|_| UNAVAILABLE)?;
            if valid_token(&secret.gh_token) {
                rows.push((
                    row.id,
                    if row.label.is_empty() {
                        row.name
                    } else {
                        row.label
                    },
                    secret.gh_login,
                    secret.gh_token,
                ));
            }
        }
        return Ok(Box::new(move |client| {
            let accounts: Vec<_> = rows
                .into_iter()
                .map(|(id, name, login, token)| {
                    let mut value = owners(client, id.clone(), login, &token);
                    value["id"] = id.into();
                    value["name"] = name.into();
                    value
                })
                .collect();
            Ok(serde_json::json!({"accounts": accounts}))
        }));
    }
    let id = call.arg("account").unwrap_or_default();
    if call.route.pattern == "GET /api/github/branches" {
        let owner = call.arg("owner").unwrap_or_default();
        let name = call.arg("name").unwrap_or_default();
        if !valid_repo(owner, name) {
            return Err(INVALID_REPO);
        }
        let token = identity_token(g, &account.email, id)?;
        let repo = format!("/repos/{owner}/{name}");
        return Ok(Box::new(move |client| branches(client, &token, &repo)));
    }
    let token = identity_token(g, &account.email, id)?;
    let id = id.to_owned();
    let query = call.arg("q").unwrap_or_default().trim().to_owned();
    let cursor = call.arg("cursor").unwrap_or_default().trim().to_owned();
    let page = if cursor.is_empty() {
        1
    } else {
        cursor
            .parse::<usize>()
            .ok()
            .filter(|p| (1..=1000).contains(p))
            .ok_or((400, "invalid cursor"))?
    };
    Ok(Box::new(move |client| {
        repos(client, id, &token, query, cursor, page)
    }))
}
