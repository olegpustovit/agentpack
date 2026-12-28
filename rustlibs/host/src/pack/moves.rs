use super::{
    bind, checkout, complete_snapshot, is_folded,
    journal::{self, Eject, Fold, Journal, LocalMove, CHANGED, NAMES},
    materialized, private_dir, secrets, sha256, write_mirror, Failure, Snapshot, LOCAL_STAMP,
    UNAVAILABLE,
};
use std::{collections::BTreeSet, path::Path};

const INDEX: Failure = (422, "Cannot update the Git index for this pack");
const GIT: Failure = (422, "Git could not stage the pack files");

pub(super) fn apply(
    home: &Path,
    directory: &Path,
    root: &Path,
    key: &str,
    action: &str,
) -> Result<(), String> {
    if !matches!(action, "fold" | "eject") {
        return Err("Unknown pack action".into());
    }
    if recover(home, directory)? {
        let (_, repo) = checkout::definition(directory);
        if (action == "fold") == repo.is_none() {
            return Ok(());
        }
    }
    let _folded = checkout::mutation_lock(home, root).map_err(|error| error.to_string())?;
    let _checkout = checkout::mutation_lock(home, directory).map_err(|error| error.to_string())?;
    let path = checkout::journal_path(home, directory);
    let folder_id = checkout::folder_identity(directory).ok_or("cannot verify checkout binding")?;
    let current = Snapshot::read(directory).map_err(|err| err.1)?;
    let mut pending = Journal::from_snapshot(directory, current).map_err(|err| err.1)?;
    let mirror = Snapshot::read(root).map_err(|err| err.1)?;
    let (parent, clean) = materialized(root).map_err(|err| err.1)?;
    if action == "fold" {
        if pending.manifest.is_none() || pending.lock.is_none() {
            return Err("This checkout has no pack to capture".into());
        }
        if !clean && !(mirror.manifest == pending.manifest && mirror.lock == pending.lock) {
            return Err(CHANGED.1.into());
        }
        git_remove(directory, true).map_err(|err| err.1)?;
        pending.pack_fold = Some(Fold {
            key: key.into(),
            directory: directory.to_owned(),
            revision: String::new(),
        });
    } else {
        if parent.is_none() || (!clean && parent.as_deref() != Some(LOCAL_STAMP)) {
            return Err("This project has no usable folded pack to eject".into());
        }
        let [manifest, lock] = complete_snapshot(root)?;
        secrets::validate(&manifest, &lock).map_err(|err| err.1)?;
        if pending
            .manifest
            .as_deref()
            .is_some_and(|bytes| bytes != manifest)
            || pending.lock.as_deref().is_some_and(|bytes| bytes != lock)
        {
            return Err("This checkout already has different pack files".into());
        }
        pending.pack_eject = Some(Eject {
            directory: directory.to_owned(),
            folder_id: folder_id.clone(),
            token: String::new(),
            index: index_snapshot(directory).map_err(|err| err.1)?,
        });
        pending.eject_manifest = manifest;
        pending.eject_lock = lock;
    }
    pending.local_move = Some(LocalMove {
        folder_id,
        root: root.to_owned(),
        previous_mirror: [
            mirror.manifest.as_deref().map(sha256),
            mirror.lock.as_deref().map(sha256),
        ],
    });
    private_dir(path.parent().ok_or(UNAVAILABLE.1)?)?;
    pending.write(&path).map_err(|err| err.1)?;
    finish(home, directory, &path, &pending).map_err(|err| err.1.into())
}

/// Finish a pending local move in this checkout. Remote Library transactions are owned by Autocode.
pub fn recover(home: &Path, directory: &Path) -> Result<bool, String> {
    let path = checkout::journal_path(home, directory);
    let Some(pending) = Journal::read(&path, directory).map_err(|err| err.1)? else {
        return Ok(false);
    };
    let local = checked_move(home, directory, &pending).map_err(|err| err.1)?;
    let _folded = checkout::mutation_lock(home, &local.root).map_err(|error| error.to_string())?;
    let _checkout =
        checkout::lock_definition(home, directory, true).map_err(|error| error.to_string())?;
    let Some(current) = Journal::read(&path, directory).map_err(|err| err.1)? else {
        return Ok(false);
    };
    if current.local_move.as_ref().map(|pending| &pending.root) != Some(&local.root) {
        return Err(CHANGED.1.into());
    }
    finish(home, directory, &path, &current).map_err(|err| err.1)?;
    Ok(true)
}

fn checked_move<'a>(
    home: &Path,
    directory: &Path,
    pending: &'a Journal,
) -> Result<&'a LocalMove, Failure> {
    let local = pending.local_move.as_ref().ok_or((
        409,
        "Finish the pending project pack transaction in Autocode",
    ))?;
    if !pending.is_pack_move()
        || !is_folded(home, &local.root)
        || checkout::folder_identity(directory).as_deref() != Some(&local.folder_id)
    {
        return Err(CHANGED);
    }
    Ok(local)
}

fn finish(home: &Path, directory: &Path, path: &Path, pending: &Journal) -> Result<(), Failure> {
    let local = checked_move(home, directory, pending)?;
    let current = Snapshot::read(directory)?;
    if let Some(fold) = &pending.pack_fold {
        if fold.directory != directory {
            return Err(CHANGED);
        }
        let manifest = pending.manifest.as_deref().ok_or(CHANGED)?;
        let lock = pending.lock.as_deref().ok_or(CHANGED)?;
        let mirror = Snapshot::read(&local.root)?;
        let complete =
            mirror.manifest.as_deref() == Some(manifest) && mirror.lock.as_deref() == Some(lock);
        for (now, before) in [
            (&current.manifest, &pending.manifest),
            (&current.lock, &pending.lock),
        ] {
            if now != before && !(complete && now.is_none()) {
                return Err(CHANGED);
            }
        }
        for ((bytes, desired), previous) in [(mirror.manifest, manifest), (mirror.lock, lock)]
            .into_iter()
            .zip(&local.previous_mirror)
        {
            if bytes.as_deref() != Some(desired) && bytes.as_deref().map(sha256) != *previous {
                return Err(CHANGED);
            }
        }
        private_dir(&local.root).map_err(|_| UNAVAILABLE)?;
        write_mirror(&local.root, manifest, lock, LOCAL_STAMP)?;
        bind(home, &local.root, directory).map_err(|_| UNAVAILABLE)?;
        git_remove(directory, false)?;
        journal::sync_parent(&directory.join(NAMES[0]))?;
    } else if let Some(eject) = &pending.pack_eject {
        if eject.directory != directory || eject.folder_id != local.folder_id {
            return Err(CHANGED);
        }
        secrets::validate(&pending.eject_manifest, &pending.eject_lock)?;
        let desired = [
            pending.eject_manifest.as_slice(),
            pending.eject_lock.as_slice(),
        ];
        let current = [&current.manifest, &current.lock];
        for ((now, before), desired) in current
            .iter()
            .zip([&pending.manifest, &pending.lock])
            .zip(desired)
        {
            if *now != before && now.as_deref() != Some(desired) {
                return Err(CHANGED);
            }
        }
        if unchanged_index(directory, &eject.index)? {
            for ((name, now), desired) in NAMES.into_iter().zip(current).zip(desired) {
                if now.as_deref() != Some(desired) {
                    journal::publish(&directory.join(name), desired, 0o644)?;
                }
            }
            if !unchanged_index(directory, &eject.index)? {
                return Err(CHANGED);
            }
            checkout::git(directory, &["add", "--", NAMES[0], NAMES[1]]).ok_or(INDEX)?;
        } else {
            // A completed Git add is recoverable only while both index entries still match the worktree.
            index_snapshot(directory)?;
            let files = git(directory, &["ls-files", "-z"])?;
            if !current
                .iter()
                .zip(desired)
                .all(|(now, bytes)| now.as_deref() == Some(bytes))
                || NAMES
                    .iter()
                    .any(|name| !files.split_terminator('\0').any(|file| file == *name))
                || !git(directory, &["diff", "--name-only", "--no-renames", "-z"])?.is_empty()
            {
                return Err(CHANGED);
            }
        }
    }
    journal::remove(path)
}

pub fn git_remove(directory: &Path, dry: bool) -> Result<(), Failure> {
    let flag = if dry { "-n" } else { "--ignore-unmatch" };
    checkout::git(directory, &["rm", flag, "--", NAMES[0], NAMES[1]]).ok_or(GIT)?;
    Ok(())
}

fn git(directory: &Path, args: &[&str]) -> Result<String, Failure> {
    let mut args = args.to_vec();
    args.extend(["--", NAMES[0], NAMES[1]]);
    checkout::git(directory, &args).ok_or(INDEX)
}

fn unchanged_index(directory: &Path, snapshot: &str) -> Result<bool, Failure> {
    let original = snapshot.splitn(3, '\0').nth(2).ok_or(CHANGED)?;
    let entries = git(directory, &["ls-files", "-v", "--stage", "-z"])?;
    Ok(entries
        .split_terminator('\0')
        .map(|line| line.strip_prefix("H "))
        .eq(original.split_terminator('\0').map(Some)))
}

pub fn index_snapshot(directory: &Path) -> Result<String, Failure> {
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
    Ok(format!(
        "{}{}{index_entries}",
        empty(NAMES[0]),
        empty(NAMES[1])
    ))
}
