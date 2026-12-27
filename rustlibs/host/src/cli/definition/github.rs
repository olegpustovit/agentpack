#[cfg(test)]
mod edits;
mod catalog;
mod git;
pub(crate) mod latest;

use super::{
    Handle, MANIFEST, Path, Value, base, decode_manifest, env, fs, io, io_detail, libraries,
    lock::Package, package, read,
};
use crate::state::{DB_EXEC, DB_PREPARE, bound_rows, db_string, execute, now_ms, scan_bound_rows};
use ap_abi::{
    ERR_OK, OP_PM_ARCHIVE_HEADER, OP_PM_ARCHIVE_PACKAGE_ROOT, OP_PM_GITHUB_CACHE_KEY,
    OP_PM_RESOLVE_CANDIDATE,
};
use flate2::read::GzDecoder;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(crate) struct Source {
    owner: String,
    repo: String,
    pub path: String,
    pub reference: String,
    blob: bool,
}

impl Source {
    pub fn from_spec(spec: &str) -> Result<Self, String> {
        let spec = spec.trim();
        let url = url::Url::parse(spec)
            .ok()
            .filter(|url| matches!(url.scheme(), "https" | "http"));
        let (segments, reference, blob) = if let Some(url) = url {
            let host = url.host_str().unwrap_or_default();
            if host != "github.com" && !host.ends_with(".github.com") {
                return Err(format!("only github.com URLs supported, got {host}"));
            }
            let mut segments = url
                .path()
                .split('/')
                .filter(|part| !part.is_empty())
                .map(|part| {
                    percent_encoding::percent_decode_str(part)
                        .decode_utf8()
                        .map(|value| value.into_owned())
                        .map_err(|_| "decode GitHub URL path")
                })
                .collect::<Result<Vec<_>, _>>()?;
            if segments.len() < 2 {
                return Err("expected /owner/repo path".into());
            }
            let mut reference = "HEAD".into();
            let mut blob = false;
            if segments.len() > 2 {
                if segments.len() < 5 || !matches!(segments[2].as_str(), "tree" | "blob") {
                    return Err(format!(
                        "unsupported GitHub path (expected .../tree/... or .../blob/...): {}",
                        url.path()
                    ));
                }
                blob = segments.remove(2) == "blob";
                reference = segments.remove(2);
                if blob && segments.last().is_some_and(|s| s == "SKILL.md") {
                    segments.pop();
                    blob = false;
                }
                if blob
                    && segments.len() >= 4
                    && segments.last().is_some_and(|s| s == "plugin.json")
                    && matches!(
                        segments[segments.len() - 2].as_str(),
                        ".claude-plugin" | ".cursor-plugin" | ".codex-plugin" | ".omp-plugin"
                    )
                {
                    segments.truncate(segments.len() - 2);
                    blob = false;
                }
            }
            (segments, reference, blob)
        } else {
            let (path, reference) = spec.rsplit_once('@').unwrap_or((spec, "HEAD"));
            let path = path.trim_start_matches("github.com/");
            if path.starts_with("library/") {
                return Err("Library package installation is unavailable in this Rust host".into());
            }
            (
                path.split('/')
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect(),
                reference.to_owned(),
                false,
            )
        };
        let [owner, repo, path @ ..] = segments.as_slice() else {
            return Err(format!(
                "invalid package spec {spec:?}: expected owner/repo[/path]"
            ));
        };
        let owner = owner.to_ascii_lowercase();
        let repo = repo.trim_end_matches(".git").to_ascii_lowercase();
        let safe = |word: &str| {
            !matches!(word, "" | "." | "..")
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        };
        if !safe(&owner) || !safe(&repo) {
            return Err("invalid GitHub repository coordinates".into());
        }
        if path.iter().any(|part| {
            matches!(part.as_str(), "" | "." | "..") || part.contains(['\\', '\0', ':'])
        }) {
            return Err("invalid GitHub package path".into());
        }
        let reference = reference.trim().to_owned();
        if reference.contains('\0') {
            return Err("invalid GitHub reference".into());
        }
        Ok(Self {
            owner,
            repo,
            path: path.join("/"),
            reference: if reference.is_empty() {
                "HEAD".to_owned()
            } else {
                reference
            },
            blob,
        })
    }

    pub fn module(&self) -> String {
        let mut output = format!("github.com/{}/{}", self.owner, self.repo);
        if !self.path.is_empty() {
            output.push('/');
            output.push_str(&self.path);
        }
        output
    }

    pub(super) fn tree_url(&self, reference: &str) -> String {
        let mut output = format!(
            "https://github.com/{}/{}/tree/{reference}",
            self.owner, self.repo
        );
        if !self.path.is_empty() {
            output.push('/');
            output.push_str(&self.path);
        }
        output
    }

    fn repo_key(&self) -> String {
        format!("{}\0{}", self.owner, self.repo)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    Cached,
    PreferFresh,
    RequireFresh,
}

pub(crate) struct Client<'a> {
    home: &'a Path,
    network: Option<ureq::Agent>,
    token: Option<String>,
    index: Option<(Handle, bool)>,
    archives: BTreeMap<String, fs::File>,
    refreshed: BTreeMap<String, String>,
}

pub(super) enum FetchError {
    Failed(String),
    Marketplace(Vec<(String, Source)>),
}

enum CodeloadError {
    Unavailable(String),
    Fatal(String),
}

impl From<String> for FetchError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<FetchError> for String {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Failed(error) => error,
            FetchError::Marketplace(entries) => format!(
                "marketplace contains multiple plugins ({}); add the marketplace or select a plugin with --plugin",
                entries
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

#[cfg(unix)]
pub(crate) fn replace_cache_tree(staged: &Path, destination: &Path) -> Result<(), String> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    let failure = |error: rustix::io::Errno| format!("publish cache entry {}: {error}", destination.display());
    match renameat_with(CWD, staged, CWD, destination, RenameFlags::EXCHANGE) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::NOENT) => renameat_with(CWD, staged, CWD, destination, RenameFlags::NOREPLACE).map_err(failure),
        Err(error) => Err(failure(error)),
    }
}

#[cfg(windows)]
pub(crate) fn replace_cache_tree(staged: &Path, destination: &Path) -> Result<(), String> {
    use crate::platform::staging::rename;
    let failure = |error: io::Error| format!("publish cache entry {}: {error}", destination.display());
    let parent = destination.parent().ok_or("cache entry has no parent")?;
    let recovery = tempfile::Builder::new().prefix(".tmp-old-").tempdir_in(parent).map_err(failure)?;
    let backup = recovery.path().join("entry");
    let has_backup = match rename(destination, &backup, false) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(failure(error)),
    };
    if let Err(error) = rename(staged, destination, false) {
        if has_backup {
            if let Err(rollback) = rename(&backup, destination, false) {
                let recovery = recovery.keep();
                return Err(format!("{}; restore previous entry: {rollback}; retained at {}", failure(error), recovery.display()));
            }
        }
        return Err(failure(error));
    }
    Ok(())
}

impl<'a> Client<'a> {
    pub fn new(home: &'a Path) -> Self {
        Self {
            home,
            network: None,
            token: None,
            index: None,
            archives: BTreeMap::new(),
            refreshed: BTreeMap::new(),
        }
    }

    fn index(&mut self, write: bool) -> Result<&mut Handle, String> {
        if self.index.as_ref().is_some_and(|(_, writable)| !write || *writable) {
            return Ok(&mut self.index.as_mut().unwrap().0);
        }
        let path = self.home.join("cache/index.db");
        if path.symlink_metadata().is_ok_and(|info| !info.is_file()) {
            return Err("cache database must be a regular file".into());
        }
        if write {
            let mut options = fs::OpenOptions::new();
            options.create(true).truncate(false).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(&path)
                .map_err(|error| format!("open cache index: {}", io_detail(&error)))?;
        }
        let mut db = libraries::load_pinned("db")?.allocate()?;
        let mode = if write { 2 } else { 1 };
        execute(&mut db, 1, &[path.as_os_str().as_encoded_bytes(), &[mode]])?;
        execute(&mut db, DB_EXEC, &[b"PRAGMA busy_timeout(5000);"])?;
        if write {
            execute(&mut db, DB_EXEC, &[b"PRAGMA journal_mode(WAL); PRAGMA synchronous(NORMAL); CREATE TABLE IF NOT EXISTS cache_entries(cache_key TEXT PRIMARY KEY,body BLOB NOT NULL); CREATE TABLE IF NOT EXISTS aliases(alias TEXT PRIMARY KEY,cache_key TEXT NOT NULL); CREATE TABLE IF NOT EXISTS github_metadata(bucket BLOB NOT NULL,key BLOB NOT NULL,body BLOB NOT NULL,PRIMARY KEY(bucket,key));"])?;
        }
        Ok(&mut self.index.insert((db, write)).0)
    }

    fn cached(&mut self, bucket: &str, key: &str) -> Result<Option<Value>, String> {
        if self.index.is_none() && !self.home.join("cache/index.db").exists() {
            return Ok(None);
        }
        let mut value = None;
        scan_bound_rows(
            self.index(false)?,
            DB_PREPARE,
            b"SELECT body FROM github_metadata WHERE bucket=? AND key=?",
            &[&blob(bucket.as_bytes()), &blob(key.as_bytes())],
            1,
            16 << 20,
            |row| {
                value = Some(
                    serde_json::from_str(&db_string(row)?)
                        .map_err(|error| format!("parse GitHub metadata: {error}"))?,
                );
                Ok(false)
            },
        )?;
        Ok(value)
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn restore_pinned(
        &mut self,
        pm: &mut Handle,
        pin: &Package,
        replace: bool,
    ) -> Result<(), String> {
        if pin.owner.is_empty() || pin.repo.is_empty() || !full_sha(&pin.commit) {
            return Err(format!("cache missing and source unavailable for {}", pin.module));
        }
        let slug = if pin.path.is_empty() {
            format!("{}/{}", pin.owner, pin.repo)
        } else {
            format!("{}/{}/{}", pin.owner, pin.repo, pin.path)
        };
        let source = Source::from_spec(&slug)?;
        if source.owner != pin.owner || source.repo != pin.repo || source.path != pin.path {
            return Err(format!("invalid locked source for {}", pin.module));
        }
        let resolved = self.package(pm, source, &pin.commit, Some(pin), Refresh::Cached, replace).map_err(String::from)?;
        if resolved.cache_key != pin.cache_key || !pin.content_hash.is_empty() && resolved.content_hash != pin.content_hash {
            return Err(format!("restored package disagrees with the lock for {}", pin.module));
        }
        Ok(())
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_restored(&mut self, pin: &Package) -> Result<(), String> {
        let encoded = serde_json::to_vec(&json!({
            "kind": pin.kind, "source_url": pin.url, "owner": pin.owner, "repo": pin.repo,
            "path": pin.path, "commit": pin.commit, "fetched_at_unix": now_ms()? / 1000,
        })).map_err(|error| error.to_string())?;
        bound_rows(
            self.index(true)?, DB_PREPARE,
            b"INSERT INTO cache_entries(cache_key,body) VALUES(?,?) ON CONFLICT(cache_key) DO UPDATE SET body=excluded.body",
            &[&crate::state::text_param(&pin.cache_key), &blob(&encoded)], 0,
            |_| Err("unexpected cache index row".into()),
        )
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn record_repair(&mut self, package: &Package, previous: &str) -> Result<(), String> {
        self.record_restored(package)?;
        let slot = self.home.join("cache").join(&package.cache_key);
        eprintln!(
            "repaired {}: re-fetched commit {} into {} and verified {} (the entry was {previous})",
            package.module, package.commit, slot.display(), package.content_hash
        );
        Ok(())
    }

    pub(crate) fn entry_count(&mut self) -> Result<usize, String> {
        if self.index.is_none() && !self.home.join("cache/index.db").exists() {
            return Ok(0);
        }
        let mut count = 0;
        scan_bound_rows(self.index(false)?, DB_PREPARE, b"SELECT count(*) FROM cache_entries", &[], 1, 64, |row| {
            count = usize::try_from(crate::state::take_integer(row)?).map_err(|_| "invalid cache entry count")?;
            Ok(false)
        })?;
        Ok(count)
    }

    fn record(&mut self, bucket: &str, key: &str, value: &Value) -> Result<(), String> {
        let encoded = serde_json::to_vec(value).map_err(|error| error.to_string())?;
        bound_rows(self.index(true)?, DB_PREPARE, b"INSERT INTO github_metadata(bucket,key,body) VALUES(?,?,?) ON CONFLICT(bucket,key) DO UPDATE SET body=excluded.body", &[&blob(bucket.as_bytes()), &blob(key.as_bytes()), &blob(&encoded)], 0, |_| Err("unexpected GitHub index row".into()))
    }

    pub(crate) fn with_timeout(home: &'a Path, timeout: Duration) -> Self {
        let mut client = Self::new(home);
        client.network = Some(https_client(timeout));
        client
    }

    fn network(&mut self) -> &ureq::Agent {
        self.network
            .get_or_insert_with(|| https_client(Duration::from_secs(120)))
    }

    fn get(
        &mut self,
        url: &str,
        json: bool,
        authenticated: bool,
    ) -> Result<ureq::http::Response<ureq::Body>, String> {
        let network = self.network().clone();
        let token = if authenticated { self.token.get_or_insert_with(token).as_str() } else { "" };
        let mut request = network
            .get(url)
            .header("User-Agent", format!("agentpack/{}", crate::VERSION));
        if json {
            request = request.header("Accept", "application/vnd.github+json");
        }
        if !token.is_empty() {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        request.call().map_err(|_| format!("GitHub request failed for {url}"))
    }

    pub(crate) fn refresh_repo_name(&mut self, owner: &str, repo: &str) -> Result<(), String> {
        if !valid_repo_part(owner) || !valid_repo_part(repo) { return Err("invalid GitHub repository".into()); }
        let mut url = url::Url::parse(&format!("https://api.github.com/repos/{owner}/{repo}")).map_err(|_| "invalid GitHub repository")?;
        for _ in 0..5 {
            let mut response = self.get(url.as_str(), true, true)?;
            if response.status().is_redirection() {
                let target = response.headers().get("location").and_then(|location| location.to_str().ok()).ok_or("invalid GitHub repository redirect")?;
                let next = url.join(target).map_err(|_| "invalid GitHub repository redirect")?;
                if next.origin() != url.origin() || !next.username().is_empty() || next.password().is_some() {
                    return Err("GitHub repository redirect left the API origin".into());
                }
                url = next;
                continue;
            }
            if response.status() != 200 {
                return Err("GitHub repository lookup failed".into());
            }
            let body = response.body_mut().with_config().limit(512 << 10).read_to_vec().map_err(|_| "could not read GitHub repository")?;
            let body: Value = serde_json::from_slice(&body).map_err(|_| "invalid GitHub repository")?;
            let current = body["full_name"].as_str().ok_or("GitHub repository name missing")?.to_ascii_lowercase();
            if !current.split_once('/').is_some_and(|(owner, repo)| valid_repo_part(owner) && valid_repo_part(repo)) {
                return Err("invalid GitHub repository name".into());
            }
            fs::create_dir_all(self.home.join("cache")).map_err(|_| "could not create GitHub metadata cache")?;
            return self.record("github_repo_name", &format!("{owner}\0{repo}"), &json!({"name":current,"checked_at_unix":now_ms()? / 1000}));
        }
        Err("GitHub repository redirect limit reached".into())
    }

    fn json(&mut self, endpoint: &str) -> Result<Value, String> {
        let url = format!("https://api.github.com{endpoint}");
        let mut response = self.get(&url, true, true)?;
        let status = response.status();
        if !status.is_success() {
            let mut bytes = Vec::new();
            let _ = response.body_mut().as_reader().take(500).read_to_end(&mut bytes);
            let token = self.token.as_deref().unwrap_or_default();
            let body = String::from_utf8_lossy(&bytes);
            let body = if token.is_empty() { body.into_owned() } else { body.replace(token, "<redacted>") };
            let mut message = format!("GitHub API: GET {url} -> {status}: {body}");
            if matches!(status.as_u16(), 401 | 403 | 404) {
                if let Some((owner, repo)) = endpoint.strip_prefix("/repos/").and_then(|path| path.split_once('/')).and_then(|(owner, path)| path.split_once('/').map(|(repo, _)| (owner, repo))) {
                    if token.is_empty() {
                        message.push_str(&format!("\n  hint: {owner}/{repo} may be private or missing and no GitHub credentials were found: run \x60gh auth login\x60 or set GH_TOKEN"));
                    } else {
                        message.push_str(&format!("\n  hint: the authenticated GitHub account may lack access to {owner}/{repo} (or the repository does not exist)"));
                    }
                }
            }
            return Err(message);
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_to_vec()
            .map_err(|error| format!("read GitHub response: {error}"))?;
        serde_json::from_slice(&bytes).map_err(|error| format!("GitHub API JSON: {error}"))
    }

    pub(crate) fn repo_file(
        &mut self,
        source: &Source,
        file: &str,
        ttl: Duration,
    ) -> Result<Vec<u8>, String> {
        use base64::Engine;
        let key = format!("{}\0{file}", source.repo_key());
        let decode = |value: &Value| {
            let raw = value["content"]
                .as_str()
                .ok_or("GitHub file was not inlined")?
                .replace('\n', "");
            base64::engine::general_purpose::STANDARD
                .decode(raw)
                .map_err(|_| "GitHub file was not base64 encoded")
        };
        let bucket = "github_file_cache";
        let cached = self.cached(bucket, &key)?;
        let now = now_ms()? / 1000;
        if let Some(record) = cached
            .as_ref()
            .filter(|value| fresh(value, now, ttl.as_secs() as i64))
        {
            return decode(record).map_err(str::to_owned);
        }
        let fetched = self.json(&format!(
            "/repos/{}/{}/contents/{file}",
            source.owner, source.repo
        ));
        match fetched.and_then(|body| {
            if body["encoding"] != "base64" {
                return Err("GitHub file was not inlined".into());
            }
            let bytes = decode(&body)?;
            Ok((bytes, body["content"].clone()))
        }) {
            Ok((bytes, content)) => {
                self.record(
                    bucket,
                    &key,
                    &json!({"content":content,"checked_at_unix":now}),
                )?;
                Ok(bytes)
            }
            Err(failure) => match cached {
                Some(record) => decode(&record).map_err(str::to_owned),
                None => Err(failure),
            },
        }
    }

    pub(crate) fn latest(&mut self, source: &Source, pins: &[String]) -> Result<Value, String> {
        let repo = format!("/repos/{}/{}", source.owner, source.repo);
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("per_page", "1");
        if !source.path.is_empty() {
            query.append_pair("path", &source.path);
        }
        let endpoint = format!("{repo}/commits?{}", query.finish());
        let compare_until = Instant::now() + Duration::from_secs(20);
        let result = self
            .json(&endpoint)
            .ok()
            .and_then(|result| result.as_array()?.first().cloned());
        let Some(result) = result else {
            let mut pm = libraries::load_pinned("pm")?.allocate()?;
            let commit = self.git_ref(&mut pm, source, "HEAD")?;
            let pins = if pins.contains(&commit) {
                vec![commit.clone()]
            } else {
                Vec::new()
            };
            return Ok(json!({"commit":commit,"current":pins,"exact":false}));
        };
        let commit = sha(&result["sha"]).ok_or("invalid commit in GitHub response")?;
        let mut current = Vec::new();
        let sorted: BTreeSet<_> = pins.iter().filter(|pin| full_sha(pin)).collect();
        for pin in sorted {
            if pin == &commit
                || !source.path.is_empty()
                    && Instant::now() < compare_until
                    && self
                        .json(&format!("{repo}/compare/{commit}...{pin}"))
                        .ok()
                        .is_some_and(|result| {
                            matches!(result["status"].as_str(), Some("ahead" | "identical"))
                        })
            {
                current.push(pin);
            }
        }
        let mut latest = json!({"commit":commit,"current":current,"exact":true});
        if let Some(date) = result["commit"]["committer"]["date"]
            .as_str()
            .filter(|date| !date.is_empty())
        {
            latest["committed_at"] = date.into();
        }
        Ok(latest)
    }

    fn advertised_refs(&mut self, source: &Source) -> Result<Vec<u8>, String> {
        let remote = format!("https://github.com/{}/{}.git", source.owner, source.repo);
        let cache = self.home.join("cache");
        git::refs(&cache, &remote, "").or_else(|error| {
            let token = self.token.get_or_insert_with(token);
            if token.is_empty() { Err(error) } else { git::refs(&cache, &remote, token) }
        })
    }

    fn git_ref(&mut self, pm: &mut Handle, source: &Source, reference: &str) -> Result<String, String> {
        let refs = self.advertised_refs(source)?;
        let (status, [data]) = pm.invoke(ap_abi::OP_PM_GIT_REF, &[&refs, reference.as_bytes()], 40)?;
        if status != ERR_OK { return Err("PM could not select the Git ref".into()); }
        let sha = String::from_utf8(data).map_err(|_| "invalid Git commit encoding")?;
        if !full_sha(&sha) { return Err("Git ref was not advertised".into()); }
        Ok(sha)
    }

    fn commit(
        &mut self,
        pm: &mut Handle,
        source: &Source,
        reference: &str,
        refresh: Refresh,
    ) -> Result<String, String> {
        if full_sha(reference) {
            return Ok(reference.to_ascii_lowercase());
        }
        let key = format!("{}\0{reference}", source.repo_key());
        let bucket = "github_ref_cache";
        // A marketplace can name many folders on the same branch. Resolve it once per edit.
        if refresh != Refresh::Cached {
            if let Some(head) = self.refreshed.get(&key) { return Ok(head.clone()); }
        }
        let cached = if refresh == Refresh::RequireFresh { None } else { self.cached(bucket, &key)? };
        let now = now_ms()? / 1000;
        if refresh == Refresh::Cached {
            if let Some(cached) = cached.as_ref().filter(|entry| fresh(entry, now, 900)) {
                if let Some(sha) = sha(&cached["sha"]) {
                    return Ok(sha);
                }
            }
            if let Some(tags) = self
                .cached("github_tag_cache", &source.repo_key())?
                .filter(|entry| fresh(entry, now, 3600))
            {
                if let Some(sha) = tags["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|tag| tag["name"] == reference)
                    .and_then(|tag| sha(&tag["sha"]))
                {
                    return Ok(sha);
                }
            }
        }
        let encoded =
            percent_encoding::utf8_percent_encode(reference, percent_encoding::NON_ALPHANUMERIC);
        let result = self
            .json(&format!(
                "/repos/{}/{}/commits/{encoded}",
                source.owner, source.repo
            ))
            .and_then(|body| {
                sha(&body["sha"]).ok_or_else(|| "GitHub returned an invalid commit SHA".to_owned())
            });
        let result = result.or_else(|error| self.git_ref(pm, source, reference).map_err(|_| error));
        match result {
            Ok(sha) => {
                self.record(bucket, &key, &json!({"sha":sha,"checked_at_unix": now}))?;
                if refresh != Refresh::Cached { self.refreshed.insert(key, sha.clone()); }
                Ok(sha)
            }
            Err(error) => cached
                .as_ref()
                .and_then(|body| sha(&body["sha"]))
                .ok_or(error),
        }
    }

    fn tags(&mut self, pm: &mut Handle, source: &Source, refresh: Refresh) -> Result<Value, String> {
        let bucket = "github_tag_cache";
        let key = source.repo_key();
        let cached = if refresh == Refresh::RequireFresh { None } else { self.cached(bucket, &key)? };
        let now = now_ms()? / 1000;
        if let Some(entry) = cached
            .as_ref()
            .filter(|entry| refresh == Refresh::Cached && fresh(entry, now, 3600))
        {
            return Ok(entry["tags"].clone());
        }
        let fetched = self
            .json(&format!(
                "/repos/{}/{}/tags?per_page=100",
                source.owner, source.repo
            ))
            .and_then(|result| {
                let mut tags = Vec::new();
                for tag in result.as_array().ok_or("invalid GitHub tag response")? {
                    if let (Some(name), Some(sha)) =
                        (tag["name"].as_str(), sha(&tag["commit"]["sha"]))
                    {
                        tags.push(json!({"name":name,"sha":sha}));
                    }
                }
                tags.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                Ok(Value::Array(tags))
            });
        let fetched = fetched.or_else(|error| {
            let fallback = (|| {
                let refs = self.advertised_refs(source)?;
                let (status, [data]) = pm.invoke(ap_abi::OP_PM_GIT_TAGS, &[&refs], 32 << 20)?;
                if status != ERR_OK {
                    return Err("PM could not decode Git tags".to_owned());
                }
                let mut tags = Vec::new();
                let data = std::str::from_utf8(&data).map_err(|_| "invalid Git tag encoding")?;
                if !data.is_empty() {
                    let mut fields = data
                        .strip_suffix('\0')
                        .ok_or("truncated Git tag listing")?
                        .split('\0');
                    while let Some(name) = fields.next() {
                        let sha = fields
                            .next()
                            .filter(|sha| full_sha(sha))
                            .ok_or("invalid Git tag commit")?;
                        tags.push(json!({"name":name,"sha":sha}));
                    }
                }
                Ok(Value::Array(tags))
            })();
            fallback.map_err(|_: String| error)
        });
        match fetched {
            Ok(tags) => {
                self.record(bucket, &key, &json!({"tags":tags,"checked_at_unix":now}))?;
                Ok(tags)
            }
            Err(error) => cached.map(|entry| entry["tags"].clone()).ok_or(error),
        }
    }

    pub(super) fn resolve_ref(
        &mut self,
        pm: &mut Handle,
        source: &Source,
        commit: &str,
        versions: &[String],
        tag: &str,
        branch: &str,
        previous: Option<&Package>,
        refresh: Refresh,
    ) -> Result<String, String> {
        if !commit.is_empty() {
            return Ok(commit.into());
        }
        if let Some(previous) = previous.filter(|_| refresh == Refresh::Cached) {
            let version_tag = tag.strip_prefix('v').unwrap_or(tag).split(['-', '+']).next().is_some_and(|core| {
                core.contains('.') && core.split('.').all(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
            });
            if versions.is_empty() && !version_tag {
                return Ok(previous.commit.clone());
            }
            if let Ok(tags) = self.tags(pm, source, Refresh::Cached) {
                let selected = if versions.is_empty() {
                    Ok(tag.to_owned())
                } else {
                    Self::select(pm, source, &tags, versions)
                };
                if let Ok(selected) = selected {
                    if tags.as_array().into_iter().flatten().any(|tag| {
                        tag["name"] == selected && tag["sha"].as_str().is_some_and(|sha| !sha.eq_ignore_ascii_case(&previous.commit))
                    }) {
                        return Ok(selected);
                    }
                }
            }
            return Ok(previous.commit.clone());
        }
        if !versions.is_empty() {
            let tags = self.tags(pm, source, refresh)?;
            return Self::select(pm, source, &tags, versions);
        }
        Ok([tag, branch, "HEAD"].into_iter().find(|value| !value.is_empty()).unwrap().into())
    }

    fn select(pm: &mut Handle, source: &Source, tags: &Value, versions: &[String]) -> Result<String, String> {
        let selectors = versions.iter().map(|version| version_requirements(version)).collect::<Result<Vec<_>, _>>()?;
        let mut wire = Vec::new();
        let mut candidates = Vec::new();
        for tag in tags.as_array().into_iter().flatten() {
            let Some(name) = tag["name"].as_str() else {
                continue;
            };
            let Ok(version) = semver::Version::parse(name.strip_prefix('v').unwrap_or(name)) else {
                continue;
            };
            if !selectors.iter().all(|group| group.iter().any(|selector| selector.matches(&version))) {
                continue;
            }
            for field in [
                candidates.len() as u64,
                version.major,
                version.minor,
                version.patch,
            ] {
                wire.extend(field.to_le_bytes());
            }
            wire.extend(version.pre.as_str().as_bytes());
            wire.push(0);
            candidates.push((name, version));
        }
        let (status, [data]) = pm.invoke(OP_PM_RESOLVE_CANDIDATE, &[&wire], 8)?;
        if status == ERR_OK {
            if let Ok(index) = <[u8; 8]>::try_from(data) {
                if let Some((name, _)) = candidates.get(u64::from_le_bytes(index) as usize) {
                    return Ok((*name).to_owned());
                }
            }
        }
        candidates
            .into_iter()
            .max_by(|a, b| a.1.cmp_precedence(&b.1))
            .map(|(name, _)| name.to_owned())
            .ok_or_else(|| {
                format!(
                    "no tag matching semver constraints [{}] for {}/{}",
                    versions.join(" "), source.owner, source.repo
                )
            })
    }

    fn archive(&mut self, source: &Source, commit: &str) -> Result<&mut fs::File, String> {
        let key = format!("{}/{}@{commit}", source.owner, source.repo);
        if !self.archives.contains_key(&key) {
            let temp = self.fetch_archive(source, commit)?;
            self.archives.insert(key.clone(), temp);
        }
        let file = self.archives.get_mut(&key).unwrap();
        file.seek(SeekFrom::Start(0))
            .map_err(|error| io_detail(&error))?;
        Ok(file)
    }

    fn fetch_archive(&mut self, source: &Source, commit: &str) -> Result<fs::File, String> {
        let repo = format!("{}/{}", source.owner, source.repo);
        let url = format!("https://codeload.github.com/{repo}/tar.gz/{commit}");
        let mut attempts = Vec::new();
        let mut denied = true;
        for authenticated in [false, true] {
            if authenticated && self.token.get_or_insert_with(token).is_empty() {
                break;
            }
            let label = if authenticated { "codeload-auth" } else { "codeload-anon" };
            match self.codeload(&url, authenticated) {
                Ok((_, Some(file))) => return Ok(file),
                Ok((status, None)) => {
                    denied &= matches!(status.as_u16(), 401 | 403 | 404);
                    attempts.push(format!("{label}: {status}"));
                }
                Err(CodeloadError::Unavailable(error)) => {
                    denied = false;
                    attempts.push(format!("{label}: {error}"));
                }
                Err(CodeloadError::Fatal(error)) => return Err(error),
            }
        }
        let remote = format!("https://github.com/{repo}.git");
        let cache = self.home.join("cache");
        let result = git::archive(&cache, &remote, commit, "").or_else(|error| {
            let token = self.token.get_or_insert_with(token);
            if token.is_empty() { Err(error) } else { git::archive(&cache, &remote, commit, token) }
        });
        match result {
            Ok(file) => Ok(file),
            Err(error) => {
                attempts.push(format!("git-protocol: {error}"));
                let short = commit.get(..8).unwrap_or(commit);
                let mut message = format!("all tarball sources failed for {repo}@{short}:\n  {}", attempts.join("\n  "));
                if denied {
                    let hint = if self.token.as_deref().is_none_or(str::is_empty) {
                        format!("{repo} may be private or missing and no GitHub credentials were found: run \x60gh auth login\x60 or set GH_TOKEN")
                    } else {
                        format!("the authenticated GitHub account may lack access to {repo} (or the repository does not exist)")
                    };
                    message.push_str(&format!("\n  hint: {hint}"));
                }
                Err(message)
            }
        }
    }

    fn codeload(&mut self, url: &str, authenticated: bool) -> Result<(ureq::http::StatusCode, Option<fs::File>), CodeloadError> {
        const MAX_TARBALL_BYTES: u64 = 1 << 30;
        for attempt in 0..3 {
            match self.get(url, false, authenticated) {
                Ok(mut response) => {
                    let status = response.status();
                    if status.is_success() {
                        let mut file = tempfile::tempfile_in(self.home.join("cache"))
                            .map_err(|error| CodeloadError::Fatal(io_detail(&error)))?;
                        let mut body = response.body_mut().as_reader().take(MAX_TARBALL_BYTES + 1);
                        match io::copy(&mut body, &mut file) {
                            Ok(count) if count <= MAX_TARBALL_BYTES => return Ok((status, Some(file))),
                            Ok(_) => return Err(CodeloadError::Fatal(format!("GET {url}: archive is larger than {} MiB", MAX_TARBALL_BYTES >> 20))),
                            Err(error) if attempt == 2 => return Err(CodeloadError::Unavailable(format!("download GitHub archive: {}", io_detail(&error)))),
                            Err(_) => (),
                        }
                    } else {
                        if matches!(status.as_u16(), 401 | 403 | 404) {
                            return Ok((status, None));
                        }
                        if status.as_u16() != 429 && !status.is_server_error() {
                            return Err(CodeloadError::Fatal(format!("GET {url} -> {status}")));
                        }
                        if attempt == 2 {
                            return Ok((status, None));
                        }
                    }
                }
                Err(error) if attempt == 2 => return Err(CodeloadError::Unavailable(error)),
                Err(_) => (),
            }
            std::thread::sleep(Duration::from_millis(400 << attempt));
        }
        unreachable!()
    }

    pub fn catalog_plugin(
        &mut self,
        pm: &mut Handle,
        spec: &str,
        plugin: &str,
    ) -> Result<Source, String> {
        let source = Source::from_spec(spec).map_err(|error| {
            if spec.trim().starts_with("http://") || spec.trim().starts_with("https://") {
                format!("--plugin needs a GitHub marketplace repository: {error}")
            } else {
                format!("--plugin needs a marketplace repository as owner/repo[@ref], got {spec:?}")
            }
        })?;
        // Catalog discovery can fall back. The selected package resolves its own ref below.
        let commit = self.commit(pm, &source, &source.reference, Refresh::PreferFresh)?;
        let archive = self.archive(&source, &commit)?;
        catalog::select(archive, &source, plugin)
            .map_err(|error| format!("{}/{}: {error}", source.owner, source.repo))
    }

    pub(super) fn add_package(
        &mut self,
        pm: &mut Handle,
        source: Source,
        previous: &[Package],
    ) -> Result<(String, Package), FetchError> {
        let reference = source.reference.clone();
        let module = source.module();
        let old = previous.iter().find(|p| p.module == module);
        let refresh = if old.is_none() { Refresh::RequireFresh } else { Refresh::Cached };
        let pkg = self.package(pm, source, &reference, old, refresh, false)?;
        Ok((reference, pkg))
    }

    pub(super) fn package(
        &mut self,
        pm: &mut Handle,
        mut source: Source,
        reference: &str,
        previous: Option<&Package>,
        refresh: Refresh,
        repair: bool,
    ) -> Result<Package, FetchError> {
        let commit = self.commit(pm, &source, reference, refresh)?;
        if source.blob {
            let archive = self.archive(&source, &commit)?;
            source.path = package_root(pm, archive, &source.path)?;
        }
        let (status, [key]) = pm.invoke(
            OP_PM_GITHUB_CACHE_KEY,
            &[
                source.owner.as_bytes(),
                source.repo.as_bytes(),
                source.path.as_bytes(),
                commit.as_bytes(),
            ],
            64,
        )?;
        if status != ERR_OK || key.len() != 64 {
            return Err("invalid GitHub cache identity".to_owned().into());
        }
        let key = String::from_utf8(key).map_err(|_| "invalid GitHub cache key".to_owned())?;
        if !package::valid_cache_key(&key) {
            return Err("invalid GitHub cache key".to_owned().into());
        }
        let destination = self.home.join("cache").join(&key);
        let existing = previous.filter(|p| p.cache_key == key && !p.content_hash.is_empty());
        let previous_digest = if let Some(pkg) = existing.filter(|_| destination.exists()) {
            if !repair || !cfg!(unix) {
                package::verify(pm, self.home, pkg)?;
                return Ok(pkg.clone());
            }
            let Some(actual) = package::cache_mismatch(pm, self.home, pkg)? else {
                return Ok(pkg.clone());
            };
            Some(actual)
        } else {
            None
        };
        let staged = tempfile::Builder::new()
            .prefix(".agentpack-pkg-")
            .tempdir_in(self.home.join("cache"))
            .map_err(|error| io_detail(&error))?;
        let archive = self.archive(&source, &commit)?;
        unpack(pm, archive, &source.path, staged.path())?;
        let manifest = read(&staged.path().join(MANIFEST))?
            .map(|text| decode_manifest(pm, &text, base(staged.path())))
            .transpose()?;
        let conventional_package = manifest.is_some()
            || [
                "SKILL.md",
                ".claude-plugin/plugin.json",
                ".cursor-plugin/plugin.json",
                ".codex-plugin/plugin.json",
                ".omp-plugin/plugin.json",
            ]
            .iter()
            .any(|path| {
                staged
                    .path()
                    .join(path)
                    .metadata()
                    .is_ok_and(|info| info.is_file())
            });
        let prepared = match package::prepare(pm, staged.path(), manifest.as_ref()) {
            Ok(prepared) => prepared,
            Err(error) if conventional_package => return Err(error.into()),
            Err(error) => {
                let entries = catalog::multiple(staged.path(), &source)?;
                if entries.is_empty() {
                    return Err(error.into());
                }
                return Err(FetchError::Marketplace(entries));
            }
        };
        let content_hash = String::from_utf8(prepared[1..].to_vec())
            .map_err(|_| "PM returned an invalid package digest".to_owned())?;
        let pkg = Package {
            module: source.module(),
            kind: if prepared[0] == 1 { "skill" } else { "plugin" }.into(),
            url: source.tree_url(reference),
            owner: source.owner,
            repo: source.repo,
            path: source.path,
            commit,
            cache_key: key,
            content_hash,
            ..Package::default()
        };
        if let Some(existing) = existing {
            if existing.content_hash != pkg.content_hash {
                return Err(format!(
                    "content hash mismatch for {}: nothing was cached or staged",
                    pkg.module
                )
                .into());
            }
        }
        #[cfg(any(unix, windows))]
        if let Some(previous_digest) = previous_digest {
            replace_cache_tree(staged.path(), &destination)?;
            let pin = existing.expect("the mismatched cache entry has a verified pin");
            self.record_repair(pin, &previous_digest)?;
            return Ok(pin.clone());
        }
        #[cfg(not(any(unix, windows)))]
        let _ = previous_digest;
        if destination.exists() {
            package::verify(pm, self.home, &pkg)?;
        } else if let Err(error) = fs::rename(staged.path(), &destination) {
            if !destination.exists() {
                return Err(format!(
                    "publish cache entry {}: {}",
                    destination.display(),
                    io_detail(&error)
                )
                .into());
            }
            package::verify(pm, self.home, &pkg)?;
        }
        Ok(existing.cloned().unwrap_or(pkg))
    }
}

pub(crate) fn https_client(timeout: Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(crate::launch::native_tls_config())
            .max_redirects(0)
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .build(),
    )
}

pub(crate) fn valid_repo_part(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn blob(bytes: &[u8]) -> Vec<u8> {
    [b"\x04", bytes].concat()
}

pub(super) struct VersionClause {
    required: semver::VersionReq,
    excluded: Vec<semver::VersionReq>,
}

impl VersionClause {
    fn matches(&self, version: &semver::Version) -> bool {
        self.required.matches(version) && !self.excluded.iter().any(|req| req.matches(version))
    }
}

pub(super) fn version_requirements(spec: &str) -> Result<Vec<VersionClause>, String> {
    use std::sync::LazyLock;
    static RANGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"([^,\s]+)\s+-\s+([^,\s]+)").unwrap()
    });
    static COMPARATOR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(!=|>=|<=|~>|[=<>~^])?\s*v?([0-9xX*][^,\s]*)").unwrap()
    });
    let spec = spec.trim();
    if spec.is_empty() || spec.starts_with('v') {
        return Err(format!("semver: invalid semantic version requirement {spec:?}"));
    }
    spec.split("||").map(|part| {
        let part = RANGE.replace_all(part.trim(), ">=${1}, <=${2}");
        let invalid = || "semver: improper constraint".to_owned();
        let allowed_separator = |gap: &str| gap.bytes().all(|b| b.is_ascii_whitespace() || b == b',');
        let mut required = Vec::new();
        let mut excluded = Vec::new();
        let mut end = 0;
        for comparator in COMPARATOR.captures_iter(&part) {
            let matched = comparator.get(0).unwrap();
            if !allowed_separator(&part[end..matched.start()]) {
                return Err(invalid());
            }
            end = matched.end();
            let version = &comparator[2];
            match comparator.get(1).map(|op| op.as_str()) {
                Some("!=") => excluded.push(semver::VersionReq::parse(&format!("={version}")).map_err(|_| invalid())?),
                Some("~>") => required.push(format!("~{version}")),
                Some(op) => required.push(format!("{op}{version}")),
                None => required.push(version.to_owned()),
            }
        }
        if end == 0 || !allowed_separator(&part[end..]) {
            return Err(invalid());
        }
        let required = if required.is_empty() {
            semver::VersionReq::STAR
        } else {
            semver::VersionReq::parse(&required.join(", ")).map_err(|_| invalid())?
        };
        Ok(VersionClause { required, excluded })
    }).collect()
}

fn fresh(value: &Value, now: i64, ttl: i64) -> bool {
    value["checked_at_unix"]
        .as_i64()
        .is_some_and(|check| now.saturating_sub(check) <= ttl)
}
pub(super) fn full_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
fn sha(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|value| full_sha(value))
        .map(str::to_ascii_lowercase)
}

fn token() -> String {
    for key in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(value) = env::var(key) {
            if !value.trim().is_empty() {
                return value.trim().to_owned();
            }
        }
    }
    let Ok(mut child) = Command::new("gh")
        .args(["auth", "token", "--hostname", "github.com"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return String::new();
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut value = String::new();
                if child
                    .stdout
                    .take()
                    .unwrap()
                    .take(16384)
                    .read_to_string(&mut value)
                    .is_ok()
                {
                    return value.trim().to_owned();
                }
                return String::new();
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
        }
    }
}

fn package_root(pm: &mut Handle, archive: &mut fs::File, file: &str) -> Result<String, String> {
    let path = Path::new(file);
    let directories: Vec<_> = path
        .ancestors()
        .skip(1)
        .map(|p| p.to_str().unwrap())
        .collect();
    let roots = directories.join("\0") + "\0";
    let mut names = Vec::new();
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    for entry in archive.entries().map_err(|error| io_detail(&error))? {
        let entry = entry.map_err(|error| io_detail(&error))?;
        let name = entry.path_bytes();
        if let Some(slash) = name.iter().position(|&b| b == b'/') {
            names.extend_from_slice(&name[slash + 1..]);
            names.push(0);
        }
        if names.len() > 32 << 20 {
            return Err("GitHub archive paths exceed size limit".into());
        }
    }
    let (status, [data]) = pm.invoke(OP_PM_ARCHIVE_PACKAGE_ROOT, &[roots.as_bytes(), &names], 8)?;
    if status == ERR_OK {
        if let Ok(index) = <[u8; 8]>::try_from(data) {
            if let Some(root) = directories.get(u64::from_le_bytes(index) as usize) {
                return Ok((*root).to_owned());
            }
        }
    }
    Err(format!("no package root found above {file:?}"))
}

fn unpack(
    pm: &mut Handle,
    archive: &mut fs::File,
    prefix: &str,
    destination: &Path,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    let mut links = BTreeSet::<std::path::PathBuf>::new();
    let mut total = 0u64;
    for entry in archive.entries().map_err(|error| io_detail(&error))? {
        let mut entry =
            entry.map_err(|error| format!("read GitHub archive: {}", io_detail(&error)))?;
        total = total.saturating_add(entry.size());
        if total > 1 << 30 {
            return Err("unpacked GitHub archive exceeds size limit".into());
        }
        let kind = entry.header().entry_type();
        let executable = entry.header().mode().is_ok_and(|mode| mode & 0o111 != 0);
        let mut wire = Vec::new();
        let flags = (u8::from(kind.is_dir()) << 1)
            | (u8::from(kind.is_symlink()) << 2)
            | (u8::from(executable) << 3);
        wire.push(flags);
        let path = entry.path_bytes();
        wire.extend_from_slice(&path);
        let target = entry.link_name_bytes().unwrap_or_default();
        let (status, [data]) = pm.invoke(
            OP_PM_ARCHIVE_HEADER,
            &[&wire, prefix.as_bytes(), &target],
            9,
        )?;
        if status != ERR_OK || data.len() != 9 {
            return Err("unsafe GitHub archive path".into());
        }
        let action = data[0] & !4;
        if action == 0 {
            continue;
        }
        let offset = u64::from_le_bytes(data[1..].try_into().unwrap()) as usize;
        let relative =
            std::str::from_utf8(path.get(offset..).ok_or("invalid GitHub archive path")?)
                .map_err(|_| "invalid GitHub archive path encoding")?
                .trim_end_matches('/');
        if relative.contains([':', '\\'])
            || relative
                .split('/')
                .any(|part| matches!(part, "" | "." | "..") || part.ends_with(['.', ' ']))
        {
            return Err("unsafe GitHub archive path".into());
        }
        let relative = Path::new(relative);
        if relative.ancestors().skip(1).any(|p| links.contains(p)) {
            continue;
        }
        let output = destination.join(relative);
        if output
            .symlink_metadata()
            .is_ok_and(|info| info.is_symlink())
        {
            continue;
        }
        if action == 1 {
            fs::create_dir_all(&output).map_err(|error| io_detail(&error))?;
            continue;
        }
        fs::create_dir_all(output.parent().unwrap()).map_err(|error| io_detail(&error))?;
        #[cfg(unix)]
        if action == 3 {
            let target =
                std::str::from_utf8(&target).map_err(|_| "invalid GitHub archive link encoding")?;
            if std::os::unix::fs::symlink(target, &output).is_ok() {
                links.insert(relative.to_owned());
                continue;
            }
        }
        #[cfg(windows)]
        if action == 3 {
            let target =
                std::str::from_utf8(&target).map_err(|_| "invalid GitHub archive link encoding")?;
            let is_dir = output.parent().unwrap().join(target).is_dir();
            let link = if is_dir {
                std::os::windows::fs::symlink_dir(target, &output)
            } else {
                std::os::windows::fs::symlink_file(target, &output)
            };
            if link.is_ok() {
                links.insert(relative.to_owned());
                continue;
            }
        }
        drop(target);
        drop(path);
        let mut file = fs::File::create(&output).map_err(|error| io_detail(&error))?;
        if kind.is_file() {
            io::copy(&mut entry, &mut file).map_err(|error| io_detail(&error))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(if executable {
                0o755
            } else {
                0o644
            }))
            .map_err(|error| io_detail(&error))?;
        }
        #[cfg(windows)]
        crate::platform::staging::set_executable(&output, executable)
            .map_err(|error| io_detail(&error))?;
    }
    Ok(())
}
