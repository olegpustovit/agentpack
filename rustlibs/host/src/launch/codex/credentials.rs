use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::os::unix::fs::symlink as auth_symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as auth_symlink;

use serde_json::{Map, Value};

use crate::launch::files::{different_volume, directory_link, lock_file, private_dir, read_regular, same_file, write_private};

use super::legacy_auth;
use legacy_auth::LOGGED_OUT;

const CREDENTIALS: &str = ".credentials.json";
const BASELINE: &str = ".agentpack-mcp-credentials-baseline.json";
const OAUTH_LOCKS: &str = "mcp-oauth-locks";

pub(super) fn orphan_store_is_durable(root: &Path, state: &Path) -> Result<bool, String> {
    // A native CLI can replace its auth link with a new token. Leave that copy for recovery.
    match root.join("auth.json").symlink_metadata() {
        Ok(info) if info.is_symlink() => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Ok(_) => return Ok(false),
        Err(error) => return Err(error.to_string()),
    }
    let staged = read_regular(&root.join(CREDENTIALS))?;
    if staged == read_regular(&root.join(BASELINE))? {
        return Ok(true);
    }
    let durable = state.join("codex-mcp-oauth").join(CREDENTIALS);
    Ok(staged.is_some() && staged == read_regular(&durable)?)
}

#[derive(Clone)]
pub(super) struct Credentials {
    native: PathBuf,
    shared: PathBuf,
    mcp: PathBuf,
}

impl Credentials {
    pub fn new(native: &Path, home: &Path, state: &Path) -> Self {
        Self {
            native: native.join("auth.json"),
            shared: home.join("shared/codex/auth.json"),
            mcp: state.join("codex-mcp-oauth"),
        }
    }

    pub fn stage(&self, root: &Path) -> Result<(), String> {
        private_dir(self.shared.parent().unwrap())?;
        let source = self.source(true)?;
        link_auth(&source, &root.join("auth.json"))?;
        let locks = self.mcp.join(OAUTH_LOCKS);
        private_dir(&locks)?;
        directory_link(&locks, &root.join(OAUTH_LOCKS)).map_err(|error| error.to_string())?;
        self.with_mcp_lock(|| {
            let durable = self.mcp.join(CREDENTIALS);
            let staged = root.join(CREDENTIALS);
            let data = match read_regular(&durable)? {
                Some(data) => data,
                None => {
                    write_private(&durable, b"{}")?;
                    b"{}".to_vec()
                }
            };
            store(&data)?;
            match fs::hard_link(&durable, &staged) {
                Ok(()) => (),
                Err(error) if different_volume(&error) => {
                    write_private(&staged, &data)?
                }
                Err(error) => return Err(format!("stage Codex MCP credentials: {error}")),
            }
            write_private(&root.join(BASELINE), &data)
        })
    }

    pub fn verify(&self, root: &Path) -> Result<bool, String> {
        let target = root.join("auth.json");
        let candidates = [self.native.as_path(), self.shared.as_path()];
        #[cfg(windows)]
        let auth_matches = match target.symlink_metadata() {
            Ok(info) if info.is_symlink() => fs::read_link(&target)
                .is_ok_and(|link| auth_link_matches(&link, candidates)),
            Ok(info) if info.is_file() => candidates.into_iter().any(|source| same_file(&target, source)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => candidates.into_iter().all(|source| !source.exists()),
            _ => false,
        };
        #[cfg(unix)]
        let auth_matches = match fs::read_link(&target) {
            Ok(link) => candidates.into_iter().any(|path| link == path || link == canonical_target(path)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                false
            }
            Err(error) => return Err(format!("verify Codex auth link: {error}")),
        };
        if !auth_matches {
            return Ok(false);
        }
        if !same_file(&root.join(OAUTH_LOCKS), &self.mcp.join(OAUTH_LOCKS)) {
            return Ok(false);
        }
        let staged = root.join(CREDENTIALS);
        Ok(staged.symlink_metadata().is_ok_and(|info| info.is_file())
            && root
                .join(BASELINE)
                .symlink_metadata()
                .is_ok_and(|info| info.is_file()))
    }

    pub fn reconcile(&self, root: &Path) -> Result<(), String> {
        self.with_mcp_lock(|| {
            let baseline = root.join(BASELINE);
            let staged = root.join(CREDENTIALS);
            let durable = self.mcp.join(CREDENTIALS);
            let base = load_store(&baseline)?;
            let current = load_store(&staged)?;
            let mut latest = load_store(&durable)?;
            if same_file(&durable, &staged) {
                if latest != base {
                    write_store(&baseline, &latest)?;
                }
                return Ok(());
            }
            let previous = latest.clone();
            for key in base.keys().chain(current.keys().filter(|key| !base.contains_key(*key))) {
                let (before, after, discovered) = (base.get(key), current.get(key), latest.get(key));
                if after == before || after == discovered {
                    continue;
                }
                if before != discovered {
                    return Err("Codex MCP credentials changed concurrently; staged credentials retained for recovery".into());
                }
                if let Some(after) = after {
                    latest.insert(key.clone(), after.clone());
                } else {
                    latest.remove(key);
                }
            }
            if latest != previous {
                write_store(&durable, &latest)?;
            }
            if latest != current {
                write_store(&staged, &latest)?;
            }
            if latest != base {
                write_store(&baseline, &latest)?;
            }
            Ok(())
        })
    }

    pub fn finish_auth(
        &self,
        root: &Path,
        login: Option<&Path>,
        missing_means_logout: impl FnOnce() -> Result<bool, String>,
    ) -> Result<(), String> {
        let staged = root.join("auth.json");
        let mut imported_login = false;
        let acquired = if let Some(login) = login {
            let path = login.join("auth.json");
            match read_regular(&path)? {
                Some(data) => data,
                None => {
                    let Some(data) = legacy_auth::read_login(login) else {
                        return Ok(());
                    };
                    write_private(&path, &data)?;
                    imported_login = true;
                    data.to_vec()
                }
            }
        } else {
            match staged.symlink_metadata() {
                Ok(info) if info.is_symlink() => return Ok(()),
                #[cfg(windows)]
                Ok(_) if [self.native.as_path(), self.shared.as_path()]
                    .into_iter().any(|source| same_file(&staged, source)) => return Ok(()),
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if missing_means_logout()? {
                        let lock = lock_file(&self.shared.with_file_name("auth.lock"))?;
                        lock.lock().map_err(|error| error.to_string())?;
                        if !self.native.exists() {
                            legacy_auth::forget_login(self.native.parent().unwrap());
                        }
                        remove_if_present(&self.native)?;
                        remove_if_present(&self.shared)?;
                        return write_private(&self.shared.with_file_name(LOGGED_OUT), b"logout\n");
                    }
                    return link_auth(&self.source(true)?, &staged);
                }
                Err(error) => return Err(format!("inspect staged Codex auth: {error}")),
            }
            let Some(data) = read_regular(&staged)? else {
                return Err("staged Codex auth disappeared".into());
            };
            data
        };
        if !crate::gateway::credentials::harnesses::HarnessKind::Codex.valid_credential(&acquired) {
            return Err(
                "Codex produced invalid credentials; left the staged file for recovery".into(),
            );
        }
        let lock = lock_file(&self.shared.with_file_name("auth.lock"))?;
        lock.lock().map_err(|error| error.to_string())?;
        let source = if login.is_some() {
            canonical_target(&self.native)
        } else {
            self.source(false)?
        };
        if login.is_none() {
            let updated = staged
                .symlink_metadata()
                .map_err(|error| error.to_string())?;
            let updated = updated.modified().map_err(|error| error.to_string())?;
            if source.metadata().and_then(|current| current.modified()).is_ok_and(|current| current >= updated) {
                return Err(
                    "Codex sign-in changed concurrently; left the staged credential for recovery"
                        .into(),
                );
            }
        }
        if let Some(previous) = read_regular(&source)? {
            if previous != acquired {
                write_private(&self.shared.with_file_name("auth.json.previous"), &previous)?;
            }
        }
        write_private(&source, &acquired)?;
        if login.is_some() {
            remove_if_present(&self.shared.with_file_name(LOGGED_OUT))?;
        }
        if imported_login {
            legacy_auth::forget_login(login.unwrap());
        }
        let directory = tempfile::tempdir_in(root).map_err(|error| error.to_string())?;
        let candidate = directory.path().join("auth");
        link_auth(&source, &candidate)?;
        fs::rename(candidate, staged).map_err(|error| format!("restore Codex auth link: {error}"))
    }

    fn source(&self, import_legacy: bool) -> Result<PathBuf, String> {
        for path in [&self.native, &self.shared] {
            match path.metadata() {
                Ok(info) if info.is_file() => {
                    remove_if_present(&self.shared.with_file_name(LOGGED_OUT))?;
                    return Ok(canonical_target(path));
                }
                Ok(_) => return Err("Codex auth is not a regular file".into()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(format!("inspect Codex auth: {error}")),
            }
        }
        if import_legacy {
            let native = self.native.parent().unwrap();
            if let Some(path) = legacy_auth::import(native, &self.shared)? {
                return Ok(canonical_target(&path));
            }
        }
        Ok(canonical_target(&self.shared))
    }

    fn with_mcp_lock<T>(&self, action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let lock = lock_file(&self.mcp.join(OAUTH_LOCKS).join("file-store.lock"))?;
        lock.lock()
            .map_err(|error| format!("lock Codex MCP credentials: {error}"))?;
        action()
    }
}

fn remove_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("remove {}: {error}", path.display())),
    }
}

fn link_auth(source: &Path, destination: &Path) -> Result<(), String> {
    let result = auth_symlink(source, destination);
    #[cfg(windows)]
    let result = result.or_else(|error| match fs::metadata(source) {
        Ok(info) if info.is_file() => fs::hard_link(source, destination),
        Err(missing) if missing.kind() == io::ErrorKind::NotFound
            && error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD as i32) => Ok(()),
        _ => Err(error),
    });
    result.map_err(|error| format!("link Codex auth: {error}"))
}

#[cfg(windows)]
fn auth_link_matches(link: &Path, candidates: [&Path; 2]) -> bool {
    if !link.is_absolute() {
        return false;
    }
    // Canonicalize both parents so a dangling auth link still has a comparable target.
    let target = canonical_target(link);
    candidates.into_iter().any(|path| target == canonical_target(path))
}

fn canonical_target(path: &Path) -> PathBuf {
    path.parent()
        .zip(path.file_name())
        .and_then(|(parent, name)| parent.canonicalize().ok().map(|base| base.join(name)))
        .unwrap_or_else(|| path.to_owned())
}

fn store(data: &[u8]) -> Result<Map<String, Value>, String> {
    serde_json::from_slice(data).map_err(|_| "invalid Codex MCP credential store".into())
}

fn load_store(path: &Path) -> Result<Map<String, Value>, String> {
    read_regular(path)?.map_or_else(|| Ok(Map::new()), |data| store(&data))
}

fn encode_store(data: &Map<String, Value>) -> Result<Vec<u8>, String> {
    serde_json::to_vec(data).map_err(|_| "cannot encode Codex MCP credential store".into())
}

fn write_store(path: &Path, data: &Map<String, Value>) -> Result<(), String> {
    write_private(path, &encode_store(data)?)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn auth_link_matches_canonical_parent_without_a_credential_file() {
        let scratch = tempfile::tempdir().unwrap();
        let root = crate::platform::staging::without_verbatim(scratch.path().canonicalize().unwrap());
        let native = root.join("Native");
        let shared = root.join("Shared");
        fs::create_dir(&native).unwrap();
        fs::create_dir(&shared).unwrap();
        let path = native.join("auth.json");
        let alias = root.join("NATIVE/auth.json");
        let shared_auth = shared.join("auth.json");
        let candidates = [path.as_path(), shared_auth.as_path()];
        assert_ne!(alias, path);
        assert!(auth_link_matches(&alias, candidates));
        assert!(auth_link_matches(&canonical_target(&shared_auth), candidates));
        assert!(!auth_link_matches(&root.join("auth.json"), candidates));
        assert!(!auth_link_matches(&native.join("other.json"), candidates));
        assert!(!auth_link_matches(Path::new("Native/auth.json"), candidates));
    }
}
