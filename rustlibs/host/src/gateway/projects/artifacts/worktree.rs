use super::{moves::STALE, *};
use crate::gateway::credentials::secrets::base64_bytes;
use rustix::fs::{AtFlags, CWD, fsync, linkat, unlinkat};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
};

#[derive(Deserialize, Serialize)]
pub(super) struct Edit {
    pub path: String,
    pub mode: u32,
    #[serde(with = "base64_bytes")]
    pub bytes: Vec<u8>,
}

/// Keeps the original inodes for rollback and gives the proposed stage a stable
/// inode for each file that will be installed.
pub(super) struct Files<'a> {
    root: &'a Path,
    scratch: PathBuf,
    edits: &'a [Edit],
    returning: bool,
}

impl<'a> Files<'a> {
    pub(super) fn for_operation(
        root: &'a Path,
        operation: &str,
        edits: &'a [Edit],
        returning: bool,
    ) -> Result<Self, Failure> {
        if super::moves::operation(operation).as_deref() != Some(operation)
            || edits.is_empty()
            || edits.len() > tree::MAX_FILES
            || edits.windows(2).any(|pair| pair[0].path >= pair[1].path)
            || edits
                .iter()
                .any(|edit| !tree::portable(&edit.path) || edit.mode > 0o777)
            || edits.iter().map(|edit| edit.bytes.len()).sum::<usize>() > tree::MAX_BYTES
            || !root
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|info| info.is_dir())
        {
            return Err(STALE);
        }
        let scratch = root
            .join(".git")
            .join(format!("agentpack-artifact-{operation}"));
        Ok(Self {
            root,
            scratch,
            edits,
            returning,
        })
    }

    fn source(&self, index: usize) -> PathBuf {
        self.scratch.join(index.to_string())
    }

    pub(super) fn prepare(&self) -> Result<(), Failure> {
        self.check(!self.returning)?;
        self.discard()?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&self.scratch)
            .map_err(|_| STALE)?;
        for (index, edit) in self.edits.iter().enumerate() {
            let source = self.source(index);
            if self.returning {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&source)
                    .map_err(|_| STALE)?;
                file.write_all(&edit.bytes)
                    .and_then(|_| file.set_permissions(fs::Permissions::from_mode(edit.mode)))
                    .map_err(|_| STALE)?;
            } else {
                let (parent, name) =
                    tree::parent(self.root, Path::new(&edit.path), false).map_err(|_| STALE)?;
                linkat(&parent, name, CWD, &source, AtFlags::empty()).map_err(|_| STALE)?;
            }
        }
        Ok(())
    }

    pub(super) fn flush_backup(&self) -> Result<(), Failure> {
        for index in 0..self.edits.len() {
            tree::open(&self.scratch, Path::new(&index.to_string()))
                .and_then(|file| file.sync_all())
                .map_err(|_| STALE)?;
        }
        sync_directory(&self.scratch)?;
        sync_directory(self.scratch.parent().ok_or(STALE)?)
    }

    pub(super) fn projection(&self) -> BTreeMap<PathBuf, Option<PathBuf>> {
        self.edits
            .iter()
            .enumerate()
            .filter(|(_, file)| file.path.starts_with(".agents/"))
            .map(|(index, file)| {
                (
                    PathBuf::from(&file.path),
                    self.returning.then(|| self.source(index)),
                )
            })
            .collect()
    }

    pub(super) fn check(&self, should_exist: bool) -> Result<(), Failure> {
        for edit in self.edits {
            if self.present(edit)? != should_exist {
                return Err(STALE);
            }
        }
        Ok(())
    }

    fn present(&self, edit: &Edit) -> Result<bool, Failure> {
        match tree::open(self.root, Path::new(&edit.path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(STALE),
            Ok(file) => verified(file, edit).map(|_| true),
        }
    }

    pub(super) fn change(&self, should_exist: bool) -> Result<(), Failure> {
        let current = self
            .edits
            .iter()
            .map(|edit| self.present(edit))
            .collect::<Result<Vec<_>, _>>()?;
        for (index, (edit, exists)) in self.edits.iter().zip(current).enumerate() {
            if exists == should_exist {
                continue;
            }
            let (parent, name) =
                tree::parent(self.root, Path::new(&edit.path), should_exist).map_err(|_| STALE)?;
            if should_exist {
                let source = self.source(index);
                verified(
                    tree::open(&self.scratch, Path::new(&index.to_string())).map_err(|_| STALE)?,
                    edit,
                )?;
                linkat(CWD, &source, &parent, name, AtFlags::empty()).map_err(|_| STALE)?;
            } else {
                unlinkat(&parent, name, AtFlags::empty()).map_err(|_| STALE)?;
            }
            fsync(&parent).map_err(|_| STALE)?;
        }
        if !should_exist {
            for edit in self.edits.iter().rev() {
                let path = Path::new(&edit.path);
                let depth = path.components().count();
                for directory in path.ancestors().skip(1).take(depth.saturating_sub(3)) {
                    let (parent, name) = match tree::parent(self.root, directory, false) {
                        Ok(entry) => entry,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(_) => return Err(STALE),
                    };
                    match unlinkat(&parent, name, AtFlags::REMOVEDIR) {
                        Ok(()) => fsync(&parent).map_err(|_| STALE)?,
                        Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => break,
                        Err(rustix::io::Errno::NOENT) => (),
                        Err(_) => return Err(STALE),
                    }
                }
            }
        }
        self.check(should_exist)
    }

    pub(super) fn discard(&self) -> Result<(), Failure> {
        match self.scratch.symlink_metadata() {
            Ok(info) if info.is_dir() => {
                fs::remove_dir_all(&self.scratch).map_err(|_| STALE)?;
                sync_directory(self.scratch.parent().ok_or(STALE)?)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(STALE),
        }
    }
}

fn verified(file: fs::File, edit: &Edit) -> Result<(), Failure> {
    let info = file.metadata().map_err(|_| STALE)?;
    if !info.is_file()
        || info.len() != edit.bytes.len() as u64
        || info.permissions().mode() & 0o777 != edit.mode
    {
        return Err(STALE);
    }
    let mut bytes = Vec::with_capacity(edit.bytes.len());
    file.take(edit.bytes.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| STALE)?;
    if bytes != edit.bytes {
        return Err(STALE);
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), Failure> {
    fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|_| STALE)
}
