use super::{checkout, read_optional, Failure, Snapshot, UNAVAILABLE};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{
    fs,
    io::{self, Write},
};

pub const NAMES: [&str; 2] = ["agentpack.toml", "pack.lock"];
pub const CHANGED: Failure = (409, "the project changed. Review the change again");

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Fold {
    pub key: String,
    pub directory: PathBuf,
    pub revision: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Eject {
    pub directory: PathBuf,
    #[serde(rename = "FolderID")]
    pub folder_id: String,
    pub token: String,
    pub index: String,
}

#[derive(Deserialize, Serialize)]
pub struct Journal {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) local_move: Option<LocalMove>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct LocalMove {
    pub folder_id: String,
    pub root: PathBuf,
    pub previous_mirror: [Option<String>; 2],
}

#[derive(Deserialize, Serialize)]
struct Mirror {
    #[serde(with = "opt_base64_bytes")]
    stamp: Option<Vec<u8>>,
}

impl Journal {
    pub fn is_local_move(&self) -> bool {
        self.local_move.is_some()
    }

    pub fn is_pack_move(&self) -> bool {
        self.pack_fold.is_some() || self.pack_eject.is_some()
    }
    /// Capture undo data under the caller's lock, checking the reviewed source before any write.
    pub fn begin_edit(
        definition: &Path,
        initial_workspace: Option<&Path>,
        review: Option<(&str, &str)>,
    ) -> Result<Self, Failure> {
        let before = Snapshot::read(definition)?;
        if let Some((spec, expected)) = review {
            let operation = format!("install:{spec}");
            let digest = match initial_workspace {
                Some(root) if before.manifest.is_none() && before.lock.is_none() => {
                    Snapshot::read(root)?.digest(root, &operation)
                }
                _ => before.digest(definition, &operation),
            };
            if digest != expected {
                return Err(CHANGED);
            }
        }
        Self::from_snapshot(definition, before)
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
            local_move: None,
        })
    }

    pub fn track_mirror(&mut self) -> Result<(), Failure> {
        self.mirror = Some(Mirror {
            stamp: read_optional(&self.project.join(".project-pack"))?,
        });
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
        let data = serde_json::to_vec(self).map_err(|_| UNAVAILABLE)?;
        publish(path, &data, 0o600)
    }

    pub fn restore(&self) -> Result<(), Failure> {
        for (name, before, permissions) in [
            (NAMES[0], &self.manifest, self.manifest_mode),
            (NAMES[1], &self.lock, self.lock_mode),
        ] {
            let path = self.project.join(name);
            if let Some(data) = before {
                publish(&path, data, permissions)?;
            } else if regular(&path).map_err(|_| CHANGED)? {
                remove(&path)?;
            }
        }
        if let Some(mirror) = &self.mirror {
            let path = self.project.join(".project-pack");
            if let Some(stamp) = &mirror.stamp {
                publish(&path, stamp, 0o600)?;
            } else if regular(&path).map_err(|_| CHANGED)? {
                remove(&path)?;
            }
        }
        Ok(())
    }
}

pub fn remove(path: &Path) -> Result<(), Failure> {
    fs::remove_file(path).map_err(|_| UNAVAILABLE)?;
    sync_parent(path)
}

pub fn mode(path: &Path, exists: bool) -> Result<u32, Failure> {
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

pub fn publish(path: &Path, bytes: &[u8], permissions: u32) -> Result<(), Failure> {
    regular(path).map_err(|_| CHANGED)?;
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

pub fn sync_parent(path: &Path) -> Result<(), Failure> {
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or(UNAVAILABLE)?)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other(format!(
            "{} must be a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        s.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

mod opt_base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                s.serialize_str(&encoded)
            }
            None => s.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        let opt = Option::<String>::deserialize(d)?;
        match opt {
            None => Ok(None),
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}
