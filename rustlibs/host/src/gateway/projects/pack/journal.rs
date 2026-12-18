use super::*;
use crate::gateway::credentials::secrets::{base64_bytes, opt_base64_bytes};
use serde::Deserialize;
use std::{
    fs,
    io::{self, Write},
};

pub(in crate::gateway::projects) const NAMES: [&str; 2] = ["agentpack.toml", "pack.lock"];
pub(in crate::gateway::projects) const CHANGED: Failure =
    (409, "the project changed. Review the change again");

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Fold {
    pub key: String,
    pub directory: PathBuf,
    pub revision: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Eject {
    pub directory: PathBuf,
    #[serde(rename = "FolderID")]
    pub folder_id: String,
    pub token: String,
    pub index: String,
}

#[derive(Deserialize, Serialize)]
pub(in crate::gateway::projects) struct Journal {
    pub project: PathBuf,
    #[serde(with = "opt_base64_bytes")]
    pub manifest: Option<Vec<u8>>,
    #[serde(with = "opt_base64_bytes")]
    pub lock: Option<Vec<u8>>,
    had_manifest: bool,
    had_lock: bool,
    pub manifest_mode: u32,
    pub lock_mode: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    artifact_operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_fold: Option<Fold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_eject: Option<Eject>,
    #[serde(default, with = "base64_bytes", skip_serializing_if = "Vec::is_empty")]
    pub eject_manifest: Vec<u8>,
    #[serde(default, with = "base64_bytes", skip_serializing_if = "Vec::is_empty")]
    pub eject_lock: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mirror: Option<Mirror>,
}

#[derive(Deserialize, Serialize)]
struct Mirror {
    #[serde(with = "opt_base64_bytes")]
    stamp: Option<Vec<u8>>,
}

impl Journal {
    pub fn is_pack_move(&self) -> bool {
        self.pack_fold.is_some() || self.pack_eject.is_some()
    }
    pub fn from_snapshot(directory: &Path, snapshot: Snapshot) -> Result<Self, Failure> {
        let manifest_mode = mode(&directory.join(NAMES[0]), snapshot.manifest.is_some())?;
        let lock_mode = mode(&directory.join(NAMES[1]), snapshot.lock.is_some())?;
        Ok(Self {
            project: directory.to_owned(),
            had_manifest: snapshot.manifest.is_some(),
            had_lock: snapshot.lock.is_some(),
            manifest: snapshot.manifest,
            lock: snapshot.lock,
            manifest_mode,
            lock_mode,
            artifact_operation: String::new(),
            pack_fold: None,
            pack_eject: None,
            eject_manifest: Vec::new(),
            eject_lock: Vec::new(),
            mirror: None,
        })
    }

    pub fn track_mirror(&mut self) -> Result<(), Failure> {
        self.mirror = Some(Mirror { stamp: packages::read_optional(&self.project.join(".project-pack"))? });
        Ok(())
    }

    pub fn read(path: &Path, project: &Path) -> Result<Option<Self>, Failure> {
        let data = match checkout::metadata(path, 64 << 20) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(CHANGED),
        };
        let journal: Self = serde_json::from_slice(&data).map_err(|_| CHANGED)?;
        if journal.project != project
            || journal.pack_fold.is_some() && journal.pack_eject.is_some()
            || !journal.artifact_operation.is_empty()
            || journal.had_manifest != journal.manifest.is_some()
            || journal.had_lock != journal.lock.is_some()
            || journal.manifest_mode > 0o777
            || journal.lock_mode > 0o777
        {
            return Err(CHANGED);
        }
        Ok(Some(journal))
    }

    pub fn write(&self, path: &Path) -> Result<(), Failure> {
        lifecycle::publish_private(path, json_string(self)?.as_bytes()).map_err(|_| UNAVAILABLE)?;
        sync_parent(path)
    }

    pub fn restore(&self) -> Result<(), Failure> {
        for (name, before, permissions) in [
            (NAMES[0], &self.manifest, self.manifest_mode),
            (NAMES[1], &self.lock, self.lock_mode),
        ] {
            let path = self.project.join(name);
            if let Some(data) = before {
                publish(&path, data, permissions)?;
            } else if lifecycle::regular(&path).map_err(|_| CHANGED)? {
                remove(&path)?;
            }
        }
        if let Some(mirror) = &self.mirror {
            let path = self.project.join(".project-pack");
            if let Some(stamp) = &mirror.stamp {
                publish(&path, stamp, 0o600)?;
            } else if lifecycle::regular(&path).map_err(|_| CHANGED)? {
                remove(&path)?;
            }
        }
        Ok(())
    }
}

pub(in crate::gateway::projects) fn remove(path: &Path) -> Result<(), Failure> {
    fs::remove_file(path).map_err(|_| UNAVAILABLE)?;
    sync_parent(path)
}

pub(in crate::gateway::projects) fn mode(path: &Path, exists: bool) -> Result<u32, Failure> {
    if !exists {
        return Ok(0);
    }
    let info = path.symlink_metadata().map_err(|_| CHANGED)?;
    if !info.is_file() {
        return Err(CHANGED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(info.permissions().mode() & 0o777)
    }
    #[cfg(windows)]
    Ok(if info.permissions().readonly() {
        0o444
    } else {
        0o644
    })
}

pub(in crate::gateway::projects) fn publish(
    path: &Path,
    bytes: &[u8],
    permissions: u32,
) -> Result<(), Failure> {
    lifecycle::regular(path).map_err(|_| CHANGED)?;
    let mut pending = tempfile::NamedTempFile::new_in(path.parent().ok_or(UNAVAILABLE)?)
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        pending
            .as_file()
            .set_permissions(fs::Permissions::from_mode(permissions))
            .map_err(|_| UNAVAILABLE)?;
    }
    #[cfg(windows)]
    let _ = permissions;
    pending
        .write_all(bytes)
        .and_then(|_| pending.as_file().sync_all())
        .map_err(|_| UNAVAILABLE)?;
    pending.persist(path).map_err(|_| UNAVAILABLE)?;
    sync_parent(path)
}

pub(super) fn sync_parent(path: &Path) -> Result<(), Failure> {
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or(UNAVAILABLE)?)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}
