use super::{
    moves::{GIT, STALE},
    *,
};
use std::{
    io::{self, Seek, Write},
    process::Stdio,
};

pub(super) fn idle(directory: &Path) -> Result<(), Failure> {
    for name in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "index.lock",
    ] {
        if !directory
            .join(".git")
            .join(name)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            return Err(GIT);
        }
    }
    Ok(())
}

pub(super) fn clean_index(directory: &Path, paths: &[String]) -> Result<String, Failure> {
    idle(directory)?;
    let flagged = git_paths(directory, &["ls-files", "-v", "--stage", "-z"], paths)?;
    if !flagged.is_empty() && !flagged.ends_with('\0') {
        return Err(GIT);
    }
    let mut index = String::new();
    for entry in flagged.split_terminator('\0') {
        index.push_str(entry.strip_prefix("H ").ok_or(GIT)?);
        index.push('\0');
    }
    if entries(&index, paths)?.len() != paths.len() {
        return Err(GIT);
    }
    for diff in [
        &[
            "diff",
            "--cached",
            "--ita-visible-in-index",
            "--name-only",
            "--no-renames",
            "-z",
        ][..],
        &["diff", "--name-only", "--no-renames", "-z"][..],
    ] {
        if !git_paths(directory, diff, paths)?.is_empty() {
            return Err(GIT);
        }
    }
    Ok(index)
}

pub(super) fn head(directory: &Path) -> Option<String> {
    let read = || {
        let repo = gix::open_opts(directory, gix::open::Options::isolated()).ok()?;
        Some(format!("{}\n", repo.head().ok()?.id()?))
    };
    read().or_else(|| checkout::git(directory, &["rev-parse", "--verify", "HEAD"]))
}

pub(super) fn selected_index(directory: &Path, paths: &[String]) -> Result<String, Failure> {
    if let Some(selected) = read_selected_index(directory, paths) {
        return Ok(selected);
    }
    git_paths(directory, &["ls-files", "--stage", "-z"], paths)
}

fn read_selected_index(directory: &Path, paths: &[String]) -> Option<String> {
    use gix::bstr::BStr;
    use std::fmt::Write as _;

    let repo = gix::open_opts(directory, gix::open::Options::isolated()).ok()?;
    let index = repo.open_index().ok()?;
    if index.is_sparse() || paths.iter().any(|path| !path.is_ascii()) {
        return None;
    }
    let mut selected = String::new();
    for path in paths {
        match index.entry_index_by_path(BStr::new(path)) {
            Ok(slot) => {
                let entry = &index.entries()[slot];
                let mode = entry.mode.bits();
                if entry.stage_raw() != 0 || !matches!(mode, 0o100644 | 0o100755) {
                    return None;
                }
                write!(selected, "{mode:o} {} 0\t{path}\0", entry.id).ok()?;
            }
            Err(_) => {
                // Git pathspecs also select descendants when the path is a directory.
                if index.prefixed_entries(BStr::new(&format!("{path}/"))).is_some() {
                    return None;
                }
            }
        }
    }
    Some(selected)
}

pub(super) fn head_index(directory: &Path, paths: &[String]) -> Result<String, Failure> {
    let tree = git_paths(directory, &["ls-tree", "-r", "-z", "HEAD"], paths)?;
    let mut result = String::new();
    for row in tree.split_terminator('\0') {
        let (metadata, path) = row.split_once('\t').ok_or(GIT)?;
        let (mode, oid) = metadata.split_once(" blob ").ok_or(GIT)?;
        result.push_str(&format!("{mode} {oid} 0\t{path}\0"));
    }
    entries(&result, paths)?;
    Ok(result)
}

pub(super) fn entries<'a>(
    data: &'a str,
    paths: &[String],
) -> Result<BTreeMap<&'a str, (&'a str, &'a str)>, Failure> {
    let mut entries = BTreeMap::new();
    if !data.is_empty() && !data.ends_with('\0') {
        return Err(GIT);
    }
    for row in data.split_terminator('\0') {
        let (metadata, name) = row.split_once('\t').ok_or(GIT)?;
        let (mode, oid) = metadata
            .strip_suffix(" 0")
            .and_then(|row| row.split_once(' '))
            .ok_or(GIT)?;
        if !matches!(mode, "100644" | "100755")
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
            || paths
                .binary_search_by(|path| path.as_str().cmp(name))
                .is_err()
            || entries.insert(name, (mode, oid)).is_some()
        {
            return Err(GIT);
        }
    }
    Ok(entries)
}

pub(super) fn verify_blob(mode: u32, data: &[u8], entry: (&str, &str)) -> Result<(), Failure> {
    let (indexed_mode, oid) = entry;
    if (mode & 0o111 != 0) != (indexed_mode == "100755") {
        return Err(GIT);
    }
    use ring::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
    let mut digest = Context::new(if oid.len() == 40 {
        &SHA1_FOR_LEGACY_USE_ONLY
    } else {
        &SHA256
    });
    digest.update(format!("blob {}\0", data.len()).as_bytes());
    digest.update(data);
    let actual: String = digest
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != oid {
        return Err(GIT);
    }
    Ok(())
}

pub(super) fn change_index(
    directory: &Path,
    paths: &[String],
    before: &str,
    after: &str,
) -> Result<(), Failure> {
    idle(directory)?;
    let current = selected_index(directory, paths)?;
    if current == after {
        return Ok(());
    }
    if current != before {
        return Err(STALE);
    }
    let before = entries(before, paths)?;
    let after_entries = entries(after, paths)?;
    let (_, oid) = before
        .values()
        .chain(after_entries.values())
        .next()
        .ok_or(GIT)?;
    let zero = "0".repeat(oid.len());
    let mut input = tempfile::tempfile().map_err(|_| GIT)?;
    for path in paths {
        write!(input, "0 {zero}\t{path}\0").map_err(|_| GIT)?;
    }
    input
        .write_all(after.as_bytes())
        .and_then(|_| input.rewind())
        .map_err(|_| GIT)?;
    checkout::git_run(
        directory,
        &["update-index", "-z", "--index-info"],
        None,
        Stdio::from(input),
    )
    .ok_or(GIT)?;
    if selected_index(directory, paths)? != after {
        return Err(STALE);
    }
    Ok(())
}

fn git_paths(directory: &Path, args: &[&str], paths: &[String]) -> Result<String, Failure> {
    let mut result = String::new();
    for chunk in paths.chunks(10) {
        let mut arguments = Vec::with_capacity(args.len() + 2 + chunk.len());
        arguments.push("--literal-pathspecs");
        arguments.extend_from_slice(args);
        arguments.push("--");
        arguments.extend(chunk.iter().map(String::as_str));
        result.push_str(&checkout::git(directory, &arguments).ok_or(GIT)?);
    }
    Ok(result)
}
