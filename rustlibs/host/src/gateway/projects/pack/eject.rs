use super::{
    journal::{self, CHANGED, Eject, Journal, NAMES},
    *,
};
use crate::gateway::projects::{apps_config, library::capture};
use std::{
    io::{Seek, Write},
    process::Stdio,
};

const INDEX: Failure = (422, "Cannot update the Git index for this pack");

pub(super) fn eject(
    db: &mut Handle,
    directory: &Path,
    path: &Path,
    key: &str,
    pack: &Pack,
) -> Result<(), Failure> {
    let Some(head) = pack.heads.first().filter(|_| pack.location == "agentpack") else {
        return Err((422, "This project has no folded pack to eject"));
    };
    let revision = capture::revision(db, head)?;
    if revision.agentpack_id != pack.agentpack_id {
        return Err(CHANGED);
    }
    if revision.needs_local_configuration {
        return Err((
            422,
            "Move local values to an MCP connection or other local configuration before ejecting",
        ));
    }
    let current = Snapshot::read(directory)?;
    for (before, desired) in [
        (&current.manifest, &revision.manifest),
        (&current.lock, &revision.lock),
    ] {
        if before.as_deref().is_some_and(|bytes| {
            !std::str::from_utf8(bytes).is_ok_and(|text| capture::same_document(text, desired))
        }) {
            return Err((422, "This checkout already has different pack files"));
        }
    }
    let config = apps_config::stored_config(db, key)?;
    let expected_config = json_string(&config)?;
    let mut manifest = revision.manifest;
    if expected_config != json_string(apps_config::parse_config(manifest.as_bytes())?)? {
        let mut document = manifest
            .parse::<toml_edit::DocumentMut>()
            .map_err(|_| CHANGED)?;
        apps_config::replace_config(&mut document, config)?;
        manifest = document.to_string();
    }
    let index = index_snapshot(directory)?;
    let folder_id = folder_identity(directory).ok_or(CHANGED)?;
    let mut token = [0; 32];
    getrandom::fill(&mut token).map_err(|_| UNAVAILABLE)?;
    let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
    let receipt = format!("pack-eject:{token}");
    let mut pending = Journal::from_snapshot(directory, current)?;
    pending.pack_eject = Some(Eject {
        directory: directory.to_owned(),
        folder_id,
        token,
        index,
    });
    pending.eject_manifest = manifest.into_bytes();
    pending.eject_lock = revision.lock.into_bytes();
    private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
    pending.write(path)?;
    let mut attempted = false;
    let commit = transaction(db, true, |db| {
        if heads(db, &pack.agentpack_id)?.as_slice() != [head.as_str()]
            || json_string(apps_config::stored_config(db, key)?)? != expected_config
            || index_snapshot(directory)? != pending.pack_eject.as_ref().unwrap().index
        {
            return Err(CHANGED);
        }
        let current = Snapshot::read(directory)?;
        if current.manifest != pending.manifest || current.lock != pending.lock {
            return Err(CHANGED);
        }
        journal::publish(&directory.join(NAMES[0]), &pending.eject_manifest, 0o644)?;
        journal::publish(&directory.join(NAMES[1]), &pending.eject_lock, 0o644)?;
        let original_entries = pending.pack_eject.as_ref().and_then(|eject| eject.index.splitn(3, '\0').nth(2)).ok_or(CHANGED)?;
        if git(directory, &["ls-files", "--stage", "-z"])? != original_entries { return Err(CHANGED); }
        attempted = true;
        checkout::git(directory, &["add", "--", NAMES[0], NAMES[1]]).ok_or(INDEX)?;
        exec(db, &[b"UPDATE project_packs SET location='repo' WHERE key=? AND agentpack_id=? AND location='agentpack'", &text_param(key), &text_param(&pack.agentpack_id)])?;
        if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? != Some(1) {
            return Err(CHANGED);
        }
        exec(db, &[b"INSERT INTO node_settings(node_id,key,value) VALUES ((SELECT node_id FROM local_node WHERE id=1),?,'committed')", &text_param(&receipt)])
    });
    if let Err(failure) = commit {
        rollback(db, path, &pending, attempted)?;
        return Err(failure);
    }
    journal::remove(path)?;
    clear_receipt(db, &receipt)
}

pub(super) fn recover(db: &mut Handle, path: &Path, pending: &Journal) -> Result<bool, Failure> {
    rollback(db, path, pending, true)
}

fn rollback(db: &mut Handle, path: &Path, pending: &Journal, index_changed: bool) -> Result<bool, Failure> {
    let eject = pending.pack_eject.as_ref().ok_or(CHANGED)?;
    if eject.directory != pending.project
        || folder_identity(&eject.directory).as_deref() != Some(&eject.folder_id)
    {
        return Err(CHANGED);
    }
    let receipt = format!("pack-eject:{}", eject.token);
    let committed = scalar(db, b"SELECT value FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?", &[&text_param(&receipt)])?.as_deref() == Some("committed");
    if !committed {
        let current = Snapshot::read(&eject.directory)?;
        if !unchanged(
            &current.manifest,
            &pending.manifest,
            &pending.eject_manifest,
        ) || !unchanged(&current.lock, &pending.lock, &pending.eject_lock)
        {
            return Err(CHANGED);
        }
        if index_changed { restore_index(eject)?; }
        pending.restore()?;
    }
    journal::remove(path)?;
    if committed {
        clear_receipt(db, &receipt)?;
    }
    Ok(committed)
}

fn unchanged(current: &Option<Vec<u8>>, old: &Option<Vec<u8>>, new: &[u8]) -> bool {
    current == old || current.as_deref() == Some(new)
}

fn clear_receipt(db: &mut Handle, receipt: &str) -> Result<(), Failure> {
    exec(db, &[b"DELETE FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?", &text_param(receipt)])
}

fn git(directory: &Path, args: &[&str]) -> Result<String, Failure> {
    let mut args = args.to_vec();
    args.extend(["--", NAMES[0], NAMES[1]]);
    checkout::git(directory, &args).ok_or(INDEX)
}

fn index_snapshot(directory: &Path) -> Result<String, Failure> {
    let entries = git(directory, &["ls-files", "-v", "--stage", "-z"])?;
    let staged = git(
        directory,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "--ita-visible-in-index",
            "-z",
        ],
    )?;
    let unstaged = git(directory, &["diff", "--name-only", "--no-renames", "-z"])?;
    let mut indexed = BTreeSet::new();
    let mut index_entries = String::new();
    let mut normal_flags = true;
    for line in entries.split_terminator('\0') {
        let (flag, line) = line.split_once(' ').ok_or(INDEX)?;
        normal_flags &= flag == "H";
        let (metadata, name) = line.split_once('\t').ok_or(INDEX)?;
        if !metadata.ends_with(" 0") || !NAMES.contains(&name) {
            return Err((422, "Resolve unmerged pack files before ejecting"));
        }
        if staged.split_terminator('\0').any(|p| p == name)
            && unstaged.split_terminator('\0').any(|p| p == name)
        {
            return Err((422, "Preserve staged-only pack changes before ejecting"));
        }
        indexed.insert(name);
        index_entries.push_str(line);
        index_entries.push('\0');
    }
    for name in staged.split_terminator('\0') {
        if !NAMES.contains(&name)
            || !indexed.contains(name)
                && !directory
                    .join(name)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err((422, "Preserve staged-only pack changes before ejecting"));
        }
    }
    if !normal_flags {
        return Err((
            422,
            "Restore normal Git index flags on the pack files before ejecting",
        ));
    }
    let format = checkout::git(directory, &["rev-parse", "--show-object-format"]).ok_or(INDEX)?;
    let zeros = "0".repeat(if format.trim() == "sha256" { 64 } else { 40 });
    let empty = |name| format!("0 {zeros}\t{name}\0");
    Ok(format!("{}{}{index_entries}", empty(NAMES[0]), empty(NAMES[1])))
}

fn restore_index(eject: &Eject) -> Result<(), Failure> {
    let mut seen = 0;
    for line in eject.index.split_terminator('\0') {
        let (metadata, name) = line.split_once('\t').ok_or(CHANGED)?;
        if !NAMES.contains(&name) || metadata.contains(['\n', '\r', '\t']) {
            return Err(CHANGED);
        }
        seen += 1;
    }
    if !(2..=4).contains(&seen) {
        return Err(CHANGED);
    }
    let mut input = tempfile::tempfile().map_err(|_| INDEX)?;
    input
        .write_all(eject.index.as_bytes())
        .and_then(|_| input.rewind())
        .map_err(|_| INDEX)?;
    checkout::git_run(
        &eject.directory,
        &["update-index", "-z", "--index-info"],
        None,
        Stdio::from(input),
    )
    .ok_or(INDEX)?;
    Ok(())
}
