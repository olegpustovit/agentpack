use super::{digest, directory_flags, io_error, list_files, open_package_file, rejected, Error};
use crate::libraries::Handle;
use rustix::fs::{openat, Mode, CWD};
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::OwnedFd,
    },
    path::{Path, PathBuf},
};

pub(super) struct Skills {
    root: PathBuf,
    directory: OwnedFd,
    pub(super) files: Vec<PathBuf>,
    stamp: String,
}

pub(super) fn validate(
    skills: Option<&Skills>,
    pm: &mut Handle,
    workspace: &Path,
) -> Result<(), Error> {
    super::check_dot_agents(workspace)?;
    match skills {
        Some(skills) => skills.validate(pm),
        None if super::exists(&workspace.join(".agents/skills"))? => {
            Err(rejected("authored skills appeared during staging"))
        }
        None => Ok(()),
    }
}

impl Skills {
    pub(super) fn read(pm: &mut Handle, workspace: &Path) -> Result<Option<Self>, Error> {
        let root = workspace.join(".agents/skills");
        let directory = match openat(CWD, &root, directory_flags(), Mode::empty()) {
            Ok(directory) => directory,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(io_error(&root, error.into())),
        };
        let stamp = digest(pm, root.as_os_str().as_encoded_bytes())?;
        let mut files = list_files(pm, &root)?;
        // Go walks the entries of each directory in name order.
        files.sort_unstable_by(|left, right| left.components().cmp(right.components()));
        Ok(Some(Self {
            root,
            directory,
            files,
            stamp,
        }))
    }

    pub(super) fn open(&self, relative: &Path) -> Result<File, Error> {
        open_package_file(&self.directory, relative)
            .map_err(|error| io_error(&self.root.join(relative), error))
    }

    pub(super) fn validate(&self, pm: &mut Handle) -> Result<(), Error> {
        if digest(pm, self.root.as_os_str().as_encoded_bytes())? != self.stamp {
            return Err(rejected("authored skills changed during staging"));
        }
        Ok(())
    }

    pub(super) fn write(&self, bundle: &Path) -> Result<(), Error> {
        if std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() == Some("0".as_ref()) {
            return Ok(());
        }
        let staged = bundle.join("skills");
        for relative in &self.files {
            let mut input = self.open(relative)?;
            let source = self.root.join(relative);
            let info = input.metadata().map_err(|error| io_error(&source, error))?;
            if !info.is_file() {
                return Err(rejected(format!(
                    "nonregular authored skill file {}",
                    source.display()
                )));
            }
            let output = staged.join(relative);
            let parent = output.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            let scratch = tempfile::tempdir_in(parent).map_err(|error| io_error(parent, error))?;
            let file = scratch.path().join("skill");
            if fs::hard_link(&source, &file).is_ok() {
                let linked = file
                    .symlink_metadata()
                    .map_err(|error| io_error(&file, error))?;
                if (linked.dev(), linked.ino()) != (info.dev(), info.ino()) {
                    return Err(rejected(format!(
                        "authored skill changed while linking {}",
                        source.display()
                    )));
                }
            } else {
                let mut writer = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(info.mode() & 0o777)
                    .open(&file)
                    .map_err(|error| io_error(&file, error))?;
                io::copy(&mut input, &mut writer).map_err(|error| io_error(&file, error))?;
            }
            fs::rename(&file, &output).map_err(|error| io_error(&output, error))?;
        }
        Ok(())
    }
}
