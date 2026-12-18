use crate::{
    libraries,
    platform::{self, staging},
};
use ap_abi::{ERR_OK, OP_PM_STAGED_MANIFEST};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
};

const RECORD: &str = ".staged.json";
const BUNDLE: &str = "plugins/agentpack-bundle";
const MAX_RECORD: usize = 16 * 1024 * 1024;

type Failure = (u8, String);
type Entries = BTreeMap<String, Entry>;

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    kind: String,
    digest: String,
    size: i64,
    #[serde(rename = "mtime")]
    _mtime: i64,
    #[serde(default)]
    project: bool,
}

fn failure(path: &Path, error: impl std::fmt::Display) -> Failure {
    (1, format!("{}: {error}", path.display()))
}

fn regular_child(parent: &File, name: &str, directory: bool) -> io::Result<File> {
    let file = staging::open_relative(parent, OsStr::new(name))?;
    staging::check_regular(&file, directory)?;
    Ok(file)
}

fn snapshot(generation: &Path, root: &File) -> Result<Vec<u8>, Failure> {
    let bundle = generation.join(BUNDLE);
    let plugins = regular_child(root, "plugins", true).map_err(|error| failure(&bundle, error))?;
    let directory = regular_child(&plugins, "agentpack-bundle", true)
        .map_err(|error| failure(&bundle, error))?;
    let identity = staging::identity(&directory).map_err(|error| failure(&bundle, error))?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|pm| pm.allocate())
        .map_err(|error| failure(generation, error))?;
    let mut wire = b"claude\0".to_vec();
    wire.extend_from_slice(bundle.as_os_str().as_encoded_bytes());
    wire.push(0);
    let authored = generation.join(".agents");
    let (status, [data]) = pm
        .invoke(
            OP_PM_STAGED_MANIFEST,
            &[authored.as_os_str().as_encoded_bytes(), &wire],
            MAX_RECORD,
        )
        .map_err(|error| failure(generation, error))?;
    if status != ERR_OK {
        return Err((
            2,
            format!("cannot inventory {} (PM status {status})", bundle.display()),
        ));
    }
    let after = staging::open(&bundle, true)
        .and_then(|file| staging::identity(&file))
        .map_err(|error| failure(&bundle, error))?;
    if after != identity {
        return Err(failure(&bundle, "bundle changed during verification"));
    }
    Ok(data)
}

fn parse(path: &Path, data: &[u8], claude_only: bool) -> Result<Entries, Failure> {
    let mut record: BTreeMap<String, Entries> =
        serde_json::from_slice(data).map_err(|error| failure(path, error))?;
    if (claude_only && record.len() != 1) || !record.contains_key("claude") {
        return Err((
            2,
            "stage inventory requires a Claude-only generation".into(),
        ));
    }
    let entries = record.remove("claude").unwrap();
    if entries.iter().any(|(path, entry)| {
        let components = Path::new(path).components();
        path.is_empty()
            || path.contains(['\\', ':', '\0'])
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !components
                .clone()
                .all(|part| matches!(part, Component::Normal(_)))
            || entry.project
            || entry.size < 0
            || !matches!(entry.kind.as_str(), "f" | "x" | "l")
            || entry.kind != "l"
                && (entry.digest.len() != 64
                    || !entry
                        .digest
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
    }) {
        return Err((
            2,
            "stage inventory contains an invalid entry or project hard link".into(),
        ));
    }
    Ok(entries)
}

fn check(generation: &Path, owner: bool, required: bool, claude_only: bool) -> Result<(), Failure> {
    let generation = std::path::absolute(generation).map_err(|error| failure(generation, error))?;
    let root = staging::open(&generation, true).map_err(|error| failure(&generation, error))?;
    let path = generation.join(RECORD);
    let file = match regular_child(&root, RECORD, false) {
        Ok(file) => file,
        Err(error) if !required && error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failure(&path, error)),
    };
    if owner {
        platform::validate_private(&file, false).map_err(|error| failure(&path, error))?;
    }
    let metadata = file.metadata().map_err(|error| failure(&path, error))?;
    let mut bytes = Vec::new();
    (&file)
        .take((MAX_RECORD + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| failure(&path, error))?;
    let after = file.metadata().map_err(|error| failure(&path, error))?;
    if bytes.len() > MAX_RECORD
        || (metadata.len(), metadata.modified().ok()) != (after.len(), after.modified().ok())
    {
        return Err(failure(
            &path,
            "stage inventory changed or exceeds the native input limit",
        ));
    }
    let expected = parse(&path, &bytes, claude_only)?;
    let actual = parse(&path, &snapshot(&generation, &root)?, true)?;
    let bundle = generation.join(BUNDLE);
    let mut changes = Vec::new();
    for (relative, before) in &expected {
        let label = match actual.get(relative) {
            None => "missing  ",
            Some(after)
                if (before.kind.as_str(), before.size, before.digest.as_str())
                    != (after.kind.as_str(), after.size, after.digest.as_str()) =>
            {
                "modified "
            }
            _ => continue,
        };
        changes.push(format!("{label} {}", bundle.join(relative).display()));
    }
    for relative in actual
        .keys()
        .filter(|relative| !expected.contains_key(*relative))
    {
        changes.push(format!("added     {}", bundle.join(relative).display()));
    }
    if changes.is_empty() {
        Ok(())
    } else {
        changes.sort_unstable();
        Err((
            1,
            format!(
                "staged tree does not match the last sync\n  {}\n  fix       agentpack sync   (rebuilds staging from the verified cache and reports what it replaced)",
                changes.join("\n  ")
            ),
        ))
    }
}

pub(super) fn verify_prepared(
    generation: &Path,
    _owner: u32,
    required: bool,
    claude_only: bool,
) -> Result<(), Failure> {
    check(generation, true, required, claude_only)
}

pub(super) fn inventory(action: &OsStr, generation: &Path) -> Result<(), Failure> {
    match action.to_str() {
        Some("verify") => return check(generation, false, true, true),
        Some("write") => (),
        _ => {
            return Err((
                1,
                "usage: ap pm stage-inventory <write|verify> GENERATION".into(),
            ));
        }
    }
    let generation = std::path::absolute(generation).map_err(|error| failure(generation, error))?;
    let root = staging::open(&generation, true).map_err(|error| failure(&generation, error))?;
    let path = generation.join(RECORD);
    let data = snapshot(&generation, &root)?;
    parse(&path, &data, true)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(&generation).map_err(|error| failure(&path, error))?;
    platform::private_file(temporary.path(), false).map_err(|error| failure(&path, error))?;
    temporary
        .write_all(&data)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| failure(&path, error))?;
    staging::rename(temporary.path(), &path, false).map_err(|error| failure(&path, error))
}
