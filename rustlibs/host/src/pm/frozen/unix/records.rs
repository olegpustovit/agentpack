use super::{Error, claude, generation::Builder, launch_state, provenance, publication};
use super::{
    Lock, check_pins, decode, decode_manifest, digest, document, exists, io_error, libraries,
    overlay, plan_inputs, rejected, required_document, staging_profile, unsupported,
};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) const RECORD: &str = "materialized-default-claude.json";
const BUNDLE: &str = "plugins/agentpack-bundle";

pub(in crate::pm::frozen) fn stage(
    project: &Path,
    workspace: &Path,
    name: &OsStr,
    executable: Option<&Path>,
    publish: bool,
) -> Result<(), Error> {
    let project = fs::canonicalize(project).map_err(|error| io_error(project, error))?;
    let workspace = fs::canonicalize(workspace).map_err(|error| io_error(workspace, error))?;
    if !workspace.is_dir() {
        return Err(rejected("workspace must be a directory"));
    }
    let builder = Builder::open(&project)?;
    let pair = builder.lease_pair(name, publish)?;
    let dest = pair.candidate.join(RECORD);
    if executable.is_none() && exists(&dest)? {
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
    let effective = staging_profile(&workspace, manifest.as_ref(), &lock, "default", false, false)?;
    let flags = overlay(&mut pm, &lock)?;
    let cache = builder.home.join("cache");
    let launch_inputs = |executable: &Path| -> Result<_, Error> {
        Ok((
            launch_state::cache_stamp(&cache, &lock.packages)?,
            launch_state::executable_stamp(executable)?,
        ))
    };
    let before = executable.map(launch_inputs).transpose()?;
    let inputs = plan_inputs(&mut pm, &builder.home, &lock.packages, &flags, &effective, false)?;
    if inputs.iter().any(|entry| entry.restore) {
        return Err(unsupported(
            "record preparation requires verified warm cache entries",
        ));
    }

    let active = verify_bundle(&pair.active, builder.owner, true)?;
    let candidate = verify_bundle(&pair.candidate, builder.owner, executable.is_some())?;
    if digest(&mut pm, active.as_os_str().as_encoded_bytes())?
        != digest(&mut pm, candidate.as_os_str().as_encoded_bytes())?
    {
        return Err(rejected(
            "candidate bundle differs from the verified Go generation",
        ));
    }
    let (staged, digest) = provenance::go_claude_fingerprints(
        &builder.home,
        &builder.state,
        &project,
        &workspace,
        &pair.candidate,
        "default",
    )
    .map_err(rejected)?;
    let record = provenance::Materialized { digest };
    if let Some((executable, (cache_stamp, binary_stamp))) = executable.zip(before) {
        let expected =
            serde_json::to_string(&record).map_err(|error| rejected(error.to_string()))?;
        if !exists(&dest)? || required_document(&dest)? != expected.as_bytes() {
            return Err(rejected(
                "candidate requires current private materialization",
            ));
        }
        let bytes = launch_state::encode(&staged, &cache_stamp, &binary_stamp, &pair.candidate)?;
        verify_active()?;
        if launch_inputs(executable)? != (cache_stamp, binary_stamp) {
            return Err(rejected(
                "cache metadata or launch executable changed during verification",
            ));
        }
        let path = pair.candidate.join(launch_state::RECORD);
        if exists(&path)? {
            let info = path
                .symlink_metadata()
                .map_err(|error| io_error(&path, error))?;
            if info.mode() & 0o7777 != 0o600 || required_document(&path)? != bytes.as_bytes() {
                return Err(rejected(
                    "candidate launch record already exists with different bytes or permissions",
                ));
            }
            if publish {
                return publication::publish(&builder, &pair, &expected, &bytes);
            }
            return File::open(&pair.candidate)
                .and_then(|directory| directory.sync_all())
                .map_err(|error| io_error(&pair.candidate, error));
        }
        if publish {
            return Err(rejected("candidate requires current private launch state"));
        }
        return launch_state::write(&pair.candidate, bytes.as_bytes());
    }
    verify_active()?;
    write_record(&pair.candidate, &dest, record)
}

fn verify_bundle(root: &Path, owner: u32, private_records: bool) -> Result<PathBuf, Error> {
    let bundle = root.join(BUNDLE);
    let allowed: &[&str] = if private_records {
        &["plugins", ".staged.json", RECORD, launch_state::RECORD]
    } else {
        &["plugins", ".staged.json"]
    };
    only_entries(root, allowed)?;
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
