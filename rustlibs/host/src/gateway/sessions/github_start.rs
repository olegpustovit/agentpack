use super::*;
use crate::cli::definition::mcp::settings::Server;
use base64::{engine::general_purpose::STANDARD, Engine};
use projects::package_edit;
use std::path::PathBuf;
use std::sync::Mutex;
use workspace_start::{create, PrepareError, Selection, GITHUB_PREPARATION};
use worktrees::{files, git};
use zeroize::Zeroizing;

const CLONE: Duration = Duration::from_secs(30 * 60);
const SLOW: Duration = Duration::from_secs(120);
static CHECKOUT: Mutex<()> = Mutex::new(());

#[derive(Clone, Default, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Repository {
    account: String,
    owner: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    branch: String,
}

pub(super) struct ClonePlan {
    home: PathBuf,
    events: events::Hub,
    repo: Repository,
    token: Zeroizing<String>,
    account: String,
    worktree: String,
    name: String,
    carry: bool,
    specs: Vec<String>,
    servers: Vec<Server>,
}

pub(super) fn origin(repo: &Repository) -> String {
    format!("github.com/{}/{}", repo.owner, repo.name).to_ascii_lowercase()
}

pub(super) fn plan(
    g: &mut Gateway,
    call: &Call,
    input: &Input,
    native: &str,
) -> Result<ClonePlan, Failure> {
    if !native.is_empty() {
        return Err((400, "a resumed conversation keeps its own folder"));
    }
    let viewer = account(g.db, call)?;
    let browser = call.caller == Caller::Browser
        || call
            .peer
            .as_ref()
            .is_some_and(|p| p.browser && p.agent.is_empty());
    if !browser || call.actor.is_some() || viewer.email.is_empty() {
        return Err((403, "an enabled account is required for GitHub access"));
    }
    let repo = input.github.as_ref().unwrap();
    if !github::valid_repo(&repo.owner, &repo.name) {
        return Err((400, "valid GitHub owner and repository name are required"));
    }
    let branch = repo.branch.as_str();
    if !branch.is_empty() && !valid_branch(branch) {
        return Err((400, "invalid branch name"));
    }
    let token = github::identity_token(g, &viewer.email, &repo.account)?;
    let (specs, servers) = if input.transport == "acp" {
        if !viewer.owner
            && (!input.mcp_servers.is_empty()
                || input
                    .packages
                    .iter()
                    .any(|spec| spec.trim().starts_with("library/")))
        {
            return Err((
                403,
                "only the owner can add MCP servers or Library packages",
            ));
        }
        let servers = input
            .mcp_servers
            .iter()
            .cloned()
            .map(|value| {
                let server = serde_json::from_value::<Server>(value)
                    .map_err(|_| (400, "invalid MCP server"))?;
                server.validate()?;
                Ok(server)
            })
            .collect::<Result<Vec<_>, Failure>>()?;
        (input.packages.clone(), servers)
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(ClonePlan {
        home: g.archive.home.to_owned(),
        events: g.events.clone(),
        repo: repo.clone(),
        token,
        account: viewer.email,
        worktree: input.worktree.clone(),
        name: input.worktree_name.clone(),
        carry: input.carry,
        specs,
        servers,
    })
}

fn valid_branch(branch: &str) -> bool {
    branch.len() <= 255
        && branch != "@"
        && !branch.starts_with(['-', '/', '.'])
        && !branch.ends_with(['/', '.'])
        && !branch.ends_with(".lock")
        && !["..", "//", "@{", "/."]
            .iter()
            .any(|bad| branch.contains(bad))
        && !branch
            .bytes()
            .any(|c| c < 0x20 || c == 0x7f || b" ~^:?*[\\".contains(&c))
}

impl ClonePlan {
    pub(super) fn materialize(self, db: &mut Handle) -> Result<Selection, PrepareError> {
        let github_error = |cause| PrepareError {
            cause,
            response: GITHUB_PREPARATION,
        };
        let url = format!(
            "https://github.com/{}/{}.git",
            self.repo.owner, self.repo.name
        );
        let (directory, reuse) = self.checkout(db, &url).map_err(github_error)?;
        let main = directory
            .to_str()
            .ok_or_else(|| github_error("invalid checkout path".into()))?;
        let definition = if !self.servers.is_empty() || !self.specs.is_empty() {
            let settings = package_edit::Settings::for_start(self.servers, self.account);
            package_edit::edit(
                db,
                &self.home,
                &self.events,
                main,
                "add",
                &self.specs,
                "",
                Some(&settings),
            )
            .map_err(|(_, message)| message.to_owned())?
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
        } else {
            worktrees::definition_root_for(db, main)
        };
        let mut mode = self.worktree.as_str();
        let mut name = self.name.as_str();
        let mut carry = self.carry;
        let mut base = String::new();
        let branch = &self.repo.branch;
        if reuse && !branch.is_empty() {
            if mode.is_empty()
                && git::line(&directory, &["symbolic-ref", "--short", "-q", "HEAD"])
                    .as_deref()
                    .ok()
                    != Some(branch.as_str())
            {
                mode = "new";
                if name.is_empty() {
                    name = branch;
                }
            }
            if mode == "new" {
                let remote = git::line(&directory, &["remote", "get-url", "origin"])
                    .map_err(github_error)?;
                base = format!("refs/remotes/origin/{branch}");
                let refspec = format!("+refs/heads/{branch}:{base}");
                run(
                    &directory,
                    SLOW,
                    &self.token,
                    &remote,
                    &["fetch", "--quiet", "origin", "--", &refspec],
                )
                .map_err(github_error)?;
                carry = false;
            }
        }
        match mode {
            "" => Selection::checkout(main.to_owned(), definition),
            "new" => create::plan(db, &self.home, main, name, carry, &base)
                .map_err(|(_, m)| m.to_owned())?
                .create(),
            existing => workspace_start::existing(db, &self.home, main, existing)
                .map_err(|(_, m)| m.to_owned()),
        }
        .map_err(Into::into)
    }

    fn checkout(&self, db: &mut Handle, url: &str) -> Result<(PathBuf, bool), String> {
        let _guard = CHECKOUT.lock().unwrap();
        let (directory, reuse) = folders::resolve_checkout(
            db,
            &self.home,
            &origin(&self.repo),
            &self.repo.name.to_ascii_lowercase(),
        )
        .map_err(|(_, m)| m)?;
        if reuse {
            return Ok((directory, true));
        }
        let root = directory.parent().ok_or("invalid checkout path")?;
        files::private_dir(root)?;
        // Clone into a private sibling and publish only a complete checkout.
        let temp = tempfile::Builder::new()
            .prefix(".agentpack-clone-")
            .tempdir_in(root)
            .map_err(|e| e.to_string())?;
        let checkout = temp.path().join("checkout");
        let output = checkout.to_str().ok_or("invalid checkout path")?;
        let mut args = vec!["clone", "--quiet"];
        if !self.repo.branch.is_empty() {
            args.extend(["--branch", self.repo.branch.as_str()]);
        }
        args.extend(["--", url, output]);
        run(root, CLONE, &self.token, url, &args)?;
        if directory.symlink_metadata().is_ok() {
            return Err("clone destination is already in use".into());
        }
        std::fs::rename(checkout, &directory).map_err(|e| e.to_string())?;
        Ok((directory, false))
    }
}

fn run(
    dir: &Path,
    timeout: Duration,
    token: &str,
    remote: &str,
    args: &[&str],
) -> Result<(), String> {
    let allowed = url::Url::parse(remote).is_ok_and(|remote| {
        remote.scheme() == "https"
            && remote.host_str() == Some("github.com")
            && remote.port().is_none()
    });
    if !allowed {
        return git::run(dir, timeout, args).map(|_| ());
    }
    let basic = Zeroizing::new(
        STANDARD.encode(Zeroizing::new(format!("x-access-token:{token}")).as_bytes()),
    );
    let header = Zeroizing::new(format!("Authorization: Basic {}", basic.as_str()));
    git::run_env(
        dir,
        timeout,
        &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "credential.helper"),
            ("GIT_CONFIG_VALUE_0", ""),
            ("GIT_CONFIG_KEY_1", "http.https://github.com/.extraHeader"),
            ("GIT_CONFIG_VALUE_1", header.as_str()),
        ],
        args,
    )
    .map(|_| ())
    .map_err(|error| {
        error
            .replace(token, "[redacted]")
            .replace(basic.as_str(), "[redacted]")
    })
}
