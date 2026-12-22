// A session's Git: status, commit, pull request and merge for chats in their own worktree.
use super::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WORKTREE_ONLY: &str =
    "Only sessions in their own worktree can commit, open pull requests or merge.";
const SLOW: Duration = Duration::from_secs(120);
const GH_TIMEOUT: Duration = Duration::from_secs(5);
const PR_TTL: Duration = Duration::from_secs(30);

#[derive(Default, Clone, PartialEq, serde::Serialize)]
struct Checks {
    total: i64,
    passed: i64,
    failed: i64,
    pending: i64,
}

#[derive(Default, Clone, PartialEq, serde::Serialize)]
pub(in crate::gateway) struct PullRequest {
    number: i64,
    url: String,
    state: String,
    checks: Checks,
    #[serde(skip)]
    head: String,
}

#[derive(Default, serde::Serialize)]
struct SessionGit {
    available: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    deferred: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    parked: bool,
    #[serde(flatten)]
    status: git::Status,
    #[serde(skip_serializing_if = "String::is_empty")]
    base: String,
    worktree: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    main: String,
    merged: bool,
    added: i64,
    deleted: i64,
    gh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr: Option<PullRequest>,
}

fn gh() -> Option<std::path::PathBuf> {
    git::which("gh")
}

fn run_gh(dir: &str, timeout: Duration, args: &[&str]) -> Result<String, String> {
    let exe = gh().ok_or("gh is not installed")?;
    let mut child = std::process::Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().map_err(|e| e.to_string())?.is_some() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(out)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

// viewPullRequest: the branch's pull request from gh, or None.
fn view_pull_request(dir: &str, branch: &str) -> Option<PullRequest> {
    let out = run_gh(
        dir,
        GH_TIMEOUT,
        &[
            "pr",
            "view",
            branch,
            "--json",
            "number,url,state,headRefOid,statusCheckRollup",
        ],
    )
    .ok()?;
    let body: Value = serde_json::from_str(&out).ok()?;
    let number = body["number"].as_i64().filter(|n| *n != 0)?;
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let mut pr = PullRequest {
        number,
        url: text(&body, "url"),
        state: text(&body, "state"),
        head: text(&body, "headRefOid"),
        checks: Checks::default(),
    };
    for check in body["statusCheckRollup"].as_array().into_iter().flatten() {
        pr.checks.total += 1;
        let conclusion = text(check, "conclusion");
        let outcome = if conclusion.is_empty() {
            text(check, "state")
        } else {
            conclusion
        }
        .to_uppercase();
        let status = text(check, "status");
        if matches!(outcome.as_str(), "SUCCESS" | "NEUTRAL" | "SKIPPED") {
            pr.checks.passed += 1;
        } else if matches!(outcome.as_str(), "" | "PENDING" | "EXPECTED")
            || !status.is_empty() && status != "COMPLETED"
        {
            pr.checks.pending += 1;
        } else {
            pr.checks.failed += 1;
        }
    }
    Some(pr)
}

type PrCache = HashMap<String, (Instant, Option<PullRequest>)>;
static PRS: std::sync::LazyLock<Mutex<PrCache>> = std::sync::LazyLock::new(Default::default);

// cachedPullRequest asks gh at most every 30 s per branch.
pub(in crate::gateway) fn cached_pull_request(dir: &str, branch: &str) -> Option<PullRequest> {
    let key = format!("{dir}\0{branch}");
    if let Some((at, pr)) = PRS.lock().unwrap().get(&key) {
        if at.elapsed() < PR_TTL {
            return pr.clone();
        }
    }
    let pr = view_pull_request(dir, branch);
    PRS.lock()
        .unwrap()
        .insert(key, (Instant::now(), pr.clone()));
    pr
}

fn forget_pull_request(dir: &str, branch: &str) {
    PRS.lock().unwrap().remove(&format!("{dir}\0{branch}"));
}

// backgroundPullRequest: status shows at once; a changed PR refreshes the inspector by event.
fn background_pull_request(hub: &events::Hub, dir: &str, branch: &str) -> Option<PullRequest> {
    let key = format!("{dir}\0{branch}");
    let cached = PRS.lock().unwrap().get(&key).cloned();
    if cached.as_ref().is_none_or(|(at, _)| at.elapsed() >= PR_TTL) {
        static REFRESHING: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> =
            std::sync::LazyLock::new(Default::default);
        if REFRESHING.lock().unwrap().insert(key.clone()) {
            let (hub, dir, branch, before) = (
                hub.clone(),
                dir.to_owned(),
                branch.to_owned(),
                cached.as_ref().and_then(|(_, pr)| pr.clone()),
            );
            std::thread::spawn(move || {
                forget_pull_request(&dir, &branch);
                if cached_pull_request(&dir, &branch) != before {
                    hub.emit(events::Message::topic("session-git"));
                }
                REFRESHING.lock().unwrap().remove(&key);
            });
        }
    }
    cached.and_then(|(_, pr)| pr)
}

// pullRequestMerged: a squash or rebase merge, which leaves no merge in the local branch.
pub(in crate::gateway) fn pull_request_merged(dir: &str, status: &git::Status) -> bool {
    if status.branch.is_empty()
        || status.upstream.is_empty()
        || status.head.is_empty()
        || gh().is_none()
    {
        return false;
    }
    cached_pull_request(dir, &status.branch).is_some_and(|pr| {
        pr.state == "MERGED"
            && !pr.head.is_empty()
            && git::merged(Path::new(dir), &pr.head, &status.head)
    })
}

struct Local {
    directory: String,
    worktree_of: String,
}

// localSession: a session this machine runs, with a folder.
fn local_session(db: &mut Handle, call: &Call, write: bool) -> Result<Local, Failure> {
    let id = call.param("id")?;
    let missing = (404, "session not found");
    let row = if write {
        sessions::authorize_write(db, call, &id)
            .map_err(|f| if f.0 == 404 { missing } else { f })?
    } else {
        saved_sessions::lookup(db, &id, false, "")?.ok_or(missing)?
    };
    if row.node_id != mesh::node_id(db)? || row.directory.is_empty() {
        return Err(missing);
    }
    Ok(Local {
        directory: row.directory,
        worktree_of: row.worktree_of,
    })
}

// GET /api/sessions/{id}/git
pub(in crate::gateway) fn status(g: &mut Gateway, request: Request, call: &Call) {
    let home = g.archive.home.to_owned();
    let prepared = transaction(g.db, false, |db| {
        Ok((
            local_session(db, call, false)?,
            trusted_workspaces(db, &home),
        ))
    });
    let (info, roots) = match prepared {
        Ok(found) => found,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let inspect = call.arg("inspect") == Some("1");
    let (hub, route) = (g.events.clone(), call.route);
    let spawned = std::thread::Builder::new()
        .name("session-git".into())
        .spawn(move || {
            let result = if !inspect
                && (paths::requires_user_access(Path::new(&info.worktree_of))
                    || git_metadata_requires_user_access(&info.directory))
            {
                SessionGit {
                    deferred: true,
                    ..SessionGit::default()
                }
            } else {
                read(&hub, &roots, &info)
            };
            let body = serde_json::to_string(&result).unwrap_or_default();
            let reply = json_response(saved_sessions::escape_json(&body) + "\n");
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not read session Git");
    }
}

fn read(hub: &events::Hub, roots: &[String], info: &Local) -> SessionGit {
    let mut result = SessionGit::default();
    if !git::available() {
        return result;
    }
    let worktree = workspace_for(roots, &info.directory)
        .ok_or(())
        .and_then(|folder| git::worktree_main(folder, &info.directory).map_err(drop));
    let Ok(status) = git::status(Path::new(&info.directory)) else {
        let parked = read_parked(roots, info);
        if parked.parked {
            return parked;
        }
        result.removed = workspace_for(roots, &info.directory).is_some();
        result.worktree = result.removed;
        return result;
    };
    result.available = true;
    result.status = status.clone();
    let mut since = "HEAD".to_owned();
    if let Ok(git::LinkedWorktree { main, root, main_head }) = worktree {
        result.worktree = true;
        result.path = root.clone();
        result.base = git::line(Path::new(&main), &["symbolic-ref", "--short", "-q", "HEAD"])
            .unwrap_or_default();
        result.main = main;
        if !main_head.is_empty() && !status.head.is_empty() {
            let counts = git::ahead_behind(Path::new(&root), &main_head, &status.head);
            let fork = match counts {
                Ok((0, _)) => status.head.clone(),
                Ok((_, 0)) => main_head,
                _ => git::line(Path::new(&root), &["merge-base", &main_head, &status.head])
                    .unwrap_or_default(),
            };
            (result.status.ahead, result.status.behind) = counts.unwrap_or_default();
            result.merged = fork == status.head;
            if !fork.is_empty() {
                since = fork;
            }
        }
    } else if !status.upstream.is_empty() {
        result.base.clone_from(&status.upstream);
    }
    if !status.head.is_empty() {
        (result.added, result.deleted) = diffstat(&info.directory, &since, &status);
    }
    if gh().is_some() {
        result.gh = true;
        if !status.branch.is_empty() {
            result.pr = background_pull_request(hub, &info.directory, &status.branch);
        }
    }
    result
}

// sessionDiffstat: lines changed in a worktree since it left the main folder, or uncommitted only.
fn diffstat(dir: &str, since: &str, status: &git::Status) -> (i64, i64) {
    let args: Vec<&str> = if status.unstaged {
        vec!["diff", "--shortstat", since]
    } else if status.dirty != 0 {
        vec!["diff", "--cached", "--shortstat", since]
    } else if since == "HEAD" || since == status.head {
        return (0, 0);
    } else {
        vec!["diff", "--shortstat", since, &status.head]
    };
    let Ok(stat) = git::line(Path::new(dir), &args) else {
        return (0, 0);
    };
    let (mut added, mut deleted) = (0, 0);
    let words: Vec<&str> = stat.split_whitespace().collect();
    for pair in words.windows(2) {
        if let Ok(n) = pair[0].parse::<i64>() {
            if pair[1].starts_with("insertion") {
                added = n;
            } else if pair[1].starts_with("deletion") {
                deleted = n;
            }
        }
    }
    (added, deleted)
}

fn read_parked(roots: &[String], info: &Local) -> SessionGit {
    let mut result = SessionGit::default();
    if info.worktree_of.is_empty() {
        return result;
    }
    let Some((slug, root)) = roots
        .iter()
        .find_map(|folder| slug_of(folder, &info.directory))
    else {
        return result;
    };
    let Ok(top) = git::line(
        Path::new(&info.worktree_of),
        &["rev-parse", "--show-toplevel"],
    ) else {
        return result;
    };
    let reference = format!("{PARK_PREFIX}{slug}");
    if git::line(
        Path::new(&top),
        &["rev-parse", "-q", "--verify", &reference],
    )
    .is_ok_and(|s| !s.is_empty())
    {
        let row = parked(&info.worktree_of, &reference, &root);
        result = SessionGit {
            parked: true,
            worktree: true,
            available: true,
            path: root,
            main: info.worktree_of.clone(),
            base: row.base,
            merged: row.merged,
            ..SessionGit::default()
        };
        result.status.branch = row.status.branch;
        result.status.head = row.status.head;
        result.status.dirty = row.status.dirty;
        result.status.untracked = row.status.untracked;
        result.status.ahead = row.unpushed;
    }
    result
}

// worktreeSlugOf: the slug and root of the worktree a directory is in.
pub(in crate::gateway) fn slug_of(folder: &str, dir: &str) -> Option<(String, String)> {
    let root = git::worktrees_root(folder);
    let rest = paths::clean(dir)
        .strip_prefix(&format!("{root}{}", std::path::MAIN_SEPARATOR))?
        .to_owned();
    let mut parts = rest.split(std::path::MAIN_SEPARATOR);
    let (hash, slug) = (
        parts.next().filter(|p| !p.is_empty())?,
        parts.next().filter(|p| !p.is_empty())?,
    );
    Some((
        slug.to_owned(),
        Path::new(&root)
            .join(hash)
            .join(slug)
            .to_string_lossy()
            .into_owned(),
    ))
}

type Work = Box<dyn FnOnce(&str, &str) -> Reply + Send>;

// The shared guard for commit, PR and merge: a writable session in its own worktree.
fn in_worktree(g: &mut Gateway, request: Request, call: &Call, kind: &'static str, work: Work) {
    let home = g.archive.home.to_owned();
    let prepared = transaction(g.db, false, |db| {
        Ok((
            local_session(db, call, true)?,
            trusted_workspaces(db, &home),
        ))
    });
    let (info, roots) = match prepared {
        Ok(found) => found,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let receipt = match mutation_receipts::Receipt::for_account(g, &request, call, kind) {
        Ok(receipt) => receipt,
        Err(error) => return call.finish(request, Err(error)),
    };
    let logs = g.logs.hook.logs();
    let route = call.route;
    let spawned = std::thread::Builder::new()
        .name("session-git-write".into())
        .spawn(move || {
            let reply = match workspace_for(&roots, &info.directory)
                .ok_or(())
                .and_then(|folder| git::worktree_main(folder, &info.directory).map_err(drop))
            {
                Ok(git::LinkedWorktree { main, root, .. }) => {
                    let result = (|| {
                        let db = if let Some(receipt) = &receipt {
                            let mut db = sessions::connection().map_err(|_| UNAVAILABLE)?;
                            receipt.begin(&mut db)?;
                            Some((db, receipt))
                        } else { None };
                        let reply = work(&main, &root);
                        if let Some((mut db, receipt)) = db.filter(|_| reply.status_code().0 < 300) {
                            receipt.complete(&mut db)?;
                        }
                        Ok(reply)
                    })();
                    result.unwrap_or_else(|(status, message)| {
                        let mut event = crate::state::obs::Event::new(&logs.node, "gateway", "background", kind, "");
                        event.fail(message);
                        logs.record(event);
                        json_error(status, message)
                    })
                }
                Err(()) => json_error(409, WORKTREE_ONLY),
            };
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not run a session Git action");
    }
}

fn branch(root: &str) -> Result<String, Reply> {
    git::line(Path::new(root), &["symbolic-ref", "--short", "HEAD"])
        .map_err(|_| json_error(409, "The worktree is not on a branch."))
}

// POST /api/sessions/{id}/git/commit
pub(in crate::gateway) fn commit(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        message: String,
    }
    let input: Result<Option<Input>, Failure> = read_input(&mut request);
    let message = match input {
        Ok(input) => input
            .map(|i| i.message.trim().to_owned())
            .unwrap_or_default(),
        Err(failure) => return call.finish(request, Err(failure)),
    };
    if message.is_empty() {
        return call.finish(request, Err((400, "a commit message is required")));
    }
    in_worktree(
        g,
        request,
        call,
        "git-commit",
        Box::new(move |_, root| {
            let dir = Path::new(root);
            if let Err(e) = git::run(dir, git::TIMEOUT, &["add", "-A"]) {
                return json_error(409, &e);
            }
            if git::status(dir).is_ok_and(|s| s.dirty == 0) {
                return json_error(409, "Nothing to commit.");
            }
            if let Err(e) = git::run(dir, git::TIMEOUT, &["commit", "-q", "-m", &message]) {
                return json_error(409, &e);
            }
            let head = git::line(dir, &["rev-parse", "HEAD"]).unwrap_or_default();
            json_response(format!("{{\"commit\":{}}}\n", Value::from(head)))
        }),
    );
}

// compareURL: GitHub's page for opening a pull request by hand, or "" for another host.
fn compare_url(remote: &str, base: &str, branch: &str) -> String {
    static GITHUB: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"^(?:https://(?:[^@/]+@)?github\.com/|git@github\.com:|ssh://git@github\.com/)([^/]+)/([^/]+?)(?:\.git)?/?$").unwrap()
    });
    let Some(m) = GITHUB.captures(remote.trim()) else {
        return String::new();
    };
    let escape = |s: &str| percent_encoding::utf8_percent_encode(s, PATH_SEGMENT).to_string();
    format!(
        "https://github.com/{}/{}/compare/{}...{}?expand=1",
        &m[1],
        &m[2],
        escape(base),
        escape(branch)
    )
}

// url.PathEscape keeps unreserved characters and the sub-delimiters Go allows in a segment.
const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'$')
    .remove(b'&')
    .remove(b'+')
    .remove(b',')
    .remove(b':')
    .remove(b'=')
    .remove(b'@');

// POST /api/sessions/{id}/git/pr pushes the branch, then opens a pull request with gh, or returns
// GitHub's compare page when gh is not installed.
pub(in crate::gateway) fn pull_request(g: &mut Gateway, request: Request, call: &Call) {
    in_worktree(
        g,
        request,
        call,
        "git-review",
        Box::new(|main, root| {
            let branch = match branch(root) {
                Ok(branch) => branch,
                Err(reply) => return reply,
            };
            if let Err(e) = git::run(Path::new(root), SLOW, &["push", "-u", "origin", &branch]) {
                return json_error(502, &e);
            }
            let reply = |created: bool, url: &str| {
                let body = serde_json::to_string(
                    &serde_json::json!({ "created": created, "pushed": true, "url": url }),
                )
                .unwrap_or_default();
                json_response(saved_sessions::escape_json(&body) + "\n")
            };
            let base = git::line(Path::new(main), &["symbolic-ref", "--short", "-q", "HEAD"])
                .unwrap_or_default();
            let result = if gh().is_some() {
                match view_pull_request(root, &branch) {
                    Some(pr) if pr.state == "OPEN" => reply(false, &pr.url),
                    _ => {
                        let mut args = vec!["pr", "create", "--fill", "--head", &branch];
                        if !base.is_empty() {
                            args.extend(["--base", &base]);
                        }
                        match run_gh(root, SLOW, &args) {
                            Ok(out) => {
                                reply(true, out.split_whitespace().last().unwrap_or_default())
                            }
                            Err(e) => json_error(502, &e),
                        }
                    }
                }
            } else {
                let remote = git::line(Path::new(root), &["remote", "get-url", "origin"])
                    .unwrap_or_default();
                reply(
                    false,
                    &compare_url(
                        &remote,
                        if base.is_empty() { "main" } else { &base },
                        &branch,
                    ),
                )
            };
            forget_pull_request(root, &branch);
            result
        }),
    );
}

// POST /api/sessions/{id}/git/merge merges the branch into a clean main folder with --no-ff; a
// conflict is aborted.
pub(in crate::gateway) fn merge(g: &mut Gateway, request: Request, call: &Call) {
    in_worktree(
        g,
        request,
        call,
        "git-merge",
        Box::new(|main, root| {
            let branch = match branch(root) {
                Ok(branch) => branch,
                Err(reply) => return reply,
            };
            if !git::status(Path::new(root)).is_ok_and(|s| s.dirty == 0) {
                return json_error(409, "Commit the worktree's changes before merging.");
            }
            let main = Path::new(main);
            if git::line(main, &["symbolic-ref", "-q", "HEAD"]).is_err() {
                return json_error(409, "The main folder is not on a branch.");
            }
            if !git::line(main, &["status", "--porcelain", "--untracked-files=no"])
                .is_ok_and(|o| o.is_empty())
            {
                return json_error(409, "The main folder has uncommitted changes.");
            }
            if git::run(main, SLOW, &["merge", "--no-ff", "--no-edit", &branch]).is_err() {
                let _ = git::run(main, git::TIMEOUT, &["merge", "--abort"]);
                let body = "{\"conflict\":true,\"error\":\"The branch conflicts with the main folder. Nothing was merged.\"}\n";
                return json_response(body.into()).with_status_code(409);
            }
            json_response("{\"merged\":true}\n".into())
        }),
    );
}
