use super::{
    check_pins, decode, decode_manifest, digest, document, exists, io_error, libraries, overlay,
    plan_inputs, rejected, required_document, staging_profile, unsupported, Lock,
};
use super::{claude, generation::Builder, provenance, Error};
use rustix::fs::{renameat_with, RenameFlags, CWD};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const RECORD: &str = "materialized-default-claude.json";
const BUNDLE: &str = "plugins/agentpack-bundle";

pub(in crate::pm::frozen) fn stage(
    project: &Path,
    workspace: &Path,
    name: &OsStr,
) -> Result<(), Error> {
    let project = fs::canonicalize(project).map_err(|error| io_error(project, error))?;
    let workspace = fs::canonicalize(workspace).map_err(|error| io_error(workspace, error))?;
    if !workspace.is_dir() {
        return Err(rejected("workspace must be a directory"));
    }
    let builder = Builder::open(&project)?;
    let pair = builder.lease_pair(name)?;
    let dest = pair.candidate.join(RECORD);
    if exists(&dest)? {
        return Err(rejected("candidate materialization already exists"));
    }
    let verify_active = || -> Result<(), Error> {
        if !provenance::verify_claude(
            &builder.home,
            &project,
            &workspace,
            &pair.active,
            "default",
            "default",
            builder.owner,
        )
        .map_err(rejected)?
        {
            return Err(unsupported(
                "active generation lacks Go materialization provenance",
            ));
        }
        Ok(())
    };
    verify_active()?;

    let mut pm = libraries::load_pinned("pm")?.allocate()?;
    let raw_lock = required_document(&project.join("pack.lock"))?;
    let lock: Lock = decode(
        &mut pm,
        ap_abi::OP_PM_DECODE_PROJECT_LOCK,
        &[&raw_lock],
        "pack.lock",
    )?;
    check_pins(&mut pm, &lock.packages)?;
    let raw_manifest = document(&project.join("agentpack.toml"))?;
    let manifest = raw_manifest
        .as_deref()
        .map(|bytes| decode_manifest(&mut pm, bytes, &project))
        .transpose()?;
    let mode_all = staging_profile(&workspace, manifest.as_ref(), &lock)?;
    let flags = overlay(&mut pm, &lock)?;
    let inputs = plan_inputs(
        &mut pm,
        &builder.home.join("cache"),
        &lock.packages,
        &flags,
        mode_all,
    )?;
    if inputs.iter().any(|entry| entry.restore) {
        return Err(unsupported(
            "record preparation requires verified warm cache entries",
        ));
    }

    let active = verify_bundle(&pair.active, builder.owner)?;
    let candidate = verify_bundle(&pair.candidate, builder.owner)?;
    if digest(&mut pm, active.as_os_str().as_encoded_bytes())?
        != digest(&mut pm, candidate.as_os_str().as_encoded_bytes())?
    {
        return Err(rejected(
            "candidate bundle differs from the verified Go generation",
        ));
    }
    let digest = provenance::materialized(
        &builder.home,
        &builder.state,
        &project,
        &workspace,
        &pair.candidate,
        "default",
    )
    .map_err(rejected)?;
    verify_active()?;
    write_record(&pair.candidate, &dest, provenance::Materialized { digest })
}

fn verify_bundle(root: &Path, owner: u32) -> Result<PathBuf, Error> {
    let bundle = root.join(BUNDLE);
    only_entries(root, &["plugins", ".staged.json"])?;
    verify_regular_tree(root, owner)?;
    only_entries(&root.join("plugins"), &["agentpack-bundle"])?;
    only_entries(
        &bundle,
        &[
            ".claude-plugin",
            "agentpack-settings.json",
            "skills",
            "commands",
            "agents",
            "rules",
            "hooks",
            "agentpack-hooks",
            "AGENTS.md",
        ],
    )?;
    only_entries(&bundle.join(".claude-plugin"), &["plugin.json"])?;
    if required_document(&bundle.join(".claude-plugin/plugin.json"))? != claude::MANIFEST.as_bytes()
        || required_document(&bundle.join("agentpack-settings.json"))? != claude::settings_bytes()
    {
        return Err(rejected("unsupported or changed Claude launch companions"));
    }
    crate::pm::inventory::verify_claude_only(root, owner).map_err(|(code, error)| {
        if code == 2 {
            unsupported(error)
        } else {
            rejected(error)
        }
    })?;
    Ok(bundle)
}

fn only_entries(path: &Path, allowed: &[&str]) -> Result<(), Error> {
    for entry in fs::read_dir(path).map_err(|error| io_error(path, error))? {
        let entry = entry.map_err(|error| io_error(path, error))?;
        if !allowed.iter().any(|name| entry.file_name() == *name) {
            return Err(unsupported(format!(
                "unverified generation entry {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn verify_regular_tree(path: &Path, owner: u32) -> Result<(), Error> {
    let info = path
        .symlink_metadata()
        .map_err(|error| io_error(path, error))?;
    if info.uid() != owner || info.mode() & 0o022 != 0 {
        return Err(rejected(format!("unsafe staged path {}", path.display())));
    }
    if info.is_dir() {
        for entry in fs::read_dir(path).map_err(|error| io_error(path, error))? {
            let entry = entry.map_err(|error| io_error(path, error))?;
            verify_regular_tree(&entry.path(), owner)?;
        }
    } else if !info.is_file() || info.nlink() != 1 {
        return Err(unsupported(format!(
            "linked or nonregular staged file {}",
            path.display()
        )));
    }
    Ok(())
}

fn write_record(
    directory: &Path,
    path: &Path,
    record: provenance::Materialized,
) -> Result<(), Error> {
    let parent = File::open(directory).map_err(|error| io_error(directory, error))?;
    let mut file =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| io_error(directory, error))?;
    let bytes = serde_json::to_vec(&record).map_err(|error| rejected(error.to_string()))?;
    file.write_all(&bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|error| io_error(path, error))?;
    renameat_with(CWD, file.path(), CWD, path, RenameFlags::NOREPLACE)
        .map_err(|error| io_error(path, error.into()))?;
    if let Err(error) = parent.sync_all() {
        fs::remove_file(path)
            .and_then(|()| parent.sync_all())
            .map_err(|rollback| {
                rejected(format!(
                    "sync materialization record: {error}; rollback: {rollback}"
                ))
            })?;
        return Err(io_error(directory, error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_replace_failure_discards_the_synced_temporary_record() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(RECORD);
        fs::write(&path, b"existing").unwrap();
        let result = write_record(
            directory.path(),
            &path,
            provenance::Materialized {
                digest: format!("sha256:{}", "a".repeat(64)),
            },
        );
        assert!(matches!(result, Err(Error::Refused(message)) if message.contains("File exists")));
        assert_eq!(fs::read(&path).unwrap(), b"existing");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
