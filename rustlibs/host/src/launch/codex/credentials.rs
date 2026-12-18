use std::{
    fs, io,
    os::unix::fs::{symlink, MetadataExt},
    path::{Path, PathBuf},
};

use serde_json::{Map, Value};

use crate::launch::files::{lock_file, private_dir, read_regular, write_private};

use super::{legacy_auth, same_file};
use legacy_auth::LOGGED_OUT;

const CREDENTIALS: &str = ".credentials.json";
const BASELINE: &str = ".agentpack-mcp-credentials-baseline.json";
const OAUTH_LOCKS: &str = "mcp-oauth-locks";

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
        symlink(source, root.join("auth.json")).map_err(|error| error.to_string())?;
        let locks = self.mcp.join(OAUTH_LOCKS);
        private_dir(&locks)?;
        symlink(&locks, root.join(OAUTH_LOCKS)).map_err(|error| error.to_string())?;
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
                Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
                    write_private(&staged, &data)?
                }
                Err(error) => return Err(format!("stage Codex MCP credentials: {error}")),
            }
            write_private(&root.join(BASELINE), &data)
        })
    }

    pub fn verify(&self, root: &Path) -> Result<bool, String> {
        let target = root.join("auth.json");
        let link = match fs::read_link(&target) {
            Ok(path) => path,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(false)
            }
            Err(error) => return Err(format!("verify Codex auth link: {error}")),
        };
        if [self.native.as_path(), self.shared.as_path()]
            .into_iter()
            .all(|path| link != path && link != canonical_target(path))
        {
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
                    return symlink(self.source(true)?, &staged).map_err(|error| error.to_string());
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
            if source.metadata().is_ok_and(|current| {
                (current.mtime(), current.mtime_nsec()) >= (updated.mtime(), updated.mtime_nsec())
            }) {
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
        symlink(source, &candidate)
            .and_then(|()| fs::rename(candidate, staged))
            .map_err(|error| format!("restore Codex auth link: {error}"))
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

fn canonical_target(path: &Path) -> PathBuf {
    path.parent()
        .and_then(|parent| parent.canonicalize().ok())
        .map_or_else(
            || path.to_owned(),
            |base| base.join(path.file_name().unwrap()),
        )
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
