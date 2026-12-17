use super::generation::{Builder, LeasedPair, PUBLICATION_JOURNAL};
use super::{document, input_flags, io_error, launch_state, records, rejected, unsupported, Error};
use rustix::fs::{openat, Mode, CWD};
use serde::Serialize;
use std::{
    fs::{self, File, Permissions},
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

// Keep this wire format in sync with paths.stagingPublication. Only the durable
// pointer decides which complete record set Go recovery must restore.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Journal<'a> {
    modes: &'a str,
    old: &'a str,
    next: &'a str,
    previous_materialized: &'a str,
    previous_launch: &'a str,
    materialized: &'a str,
    launch: &'a str,
}

pub(super) fn publish(
    builder: &Builder,
    pair: &LeasedPair,
    materialized: &str,
    launch: &str,
) -> Result<(), Error> {
    let materialized_file = builder.state.join(records::RECORD);
    let launch_file = builder.state.join(launch_state::RECORD);
    let previous_materialized = live_record(&materialized_file, builder.owner)?;
    let previous_launch = live_record(&launch_file, builder.owner)?;
    if pair.active == pair.candidate {
        if previous_materialized == materialized && previous_launch == launch {
            return Ok(());
        }
        return Err(rejected(
            "active Claude generation has different publication records",
        ));
    }
    if !previous_launch.is_empty() {
        #[derive(serde::Deserialize)]
        struct Launch {
            digest: String,
            root: String,
        }
        let recorded: Launch = serde_json::from_str(&previous_launch)
            .map_err(|_| rejected("invalid previous Claude launch state"))?;
        if !valid_digest(&recorded.digest)
            || Path::new(&recorded.root).as_os_str() != pair.active.as_os_str()
        {
            return Err(unsupported(
                "previous Claude launch state belongs to another generation",
            ));
        }
    }
    if previous_materialized.is_empty() {
        return Err(rejected("active Claude materialization is missing"));
    }
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let old = name(&pair.active);
    let next = name(&pair.candidate);
    let journal = Journal {
        modes: builder
            .modes
            .to_str()
            .ok_or_else(|| unsupported("non-UTF-8 staging root"))?,
        old: &old,
        next: &next,
        previous_materialized: &previous_materialized,
        previous_launch: &previous_launch,
        materialized,
        launch,
    };
    sync_tree(&pair.candidate)?;
    let guard = builder.modes.join("default.current");
    let journal_file = builder.state.join(PUBLICATION_JOURNAL);
    let data = serde_json::to_string(&journal).map_err(|error| rejected(error.to_string()))?;
    let data = crate::pm::go_json_escapes(&data);
    checkpoint("before-journal");
    replace(&journal_file, data.as_bytes(), true)?;
    checkpoint("journal");
    replace(&materialized_file, materialized.as_bytes(), false)?;
    checkpoint("materialized");
    replace(&launch_file, launch.as_bytes(), false)?;
    checkpoint("launch");
    replace(&guard, format!("{next}\n").as_bytes(), false)?;
    checkpoint("pointer");
    fs::remove_file(&journal_file).map_err(|error| io_error(&journal_file, error))?;
    sync_directory(&builder.state)
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn live_record(path: &Path, owner: u32) -> Result<String, Error> {
    match path.symlink_metadata() {
        Ok(info)
            if info.is_file()
                && info.uid() == owner
                && info.nlink() == 1
                && info.mode() & 0o7777 == 0o600
                && (1..=8192).contains(&info.len()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(io_error(path, error)),
        _ => {
            return Err(rejected(format!(
                "unsafe staging record {}",
                path.display()
            )))
        }
    }
    let bytes = document(path)?.ok_or_else(|| rejected("staging record disappeared"))?;
    String::from_utf8(bytes).map_err(|_| rejected("non-UTF-8 staging record"))
}

fn replace(path: &Path, bytes: &[u8], no_replace: bool) -> Result<(), Error> {
    let parent = path.parent().unwrap();
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).map_err(|error| io_error(path, error))?;
    temporary
        .write_all(bytes)
        .and_then(|()| {
            temporary
                .as_file()
                .set_permissions(Permissions::from_mode(0o600))
        })
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| io_error(path, error))?;
    if no_replace {
        temporary.persist_noclobber(path)
    } else {
        temporary.persist(path)
    }
    .map_err(|error| io_error(path, error.error))?;
    sync_directory(parent)
}

fn sync_tree(path: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(path).map_err(|error| io_error(path, error))? {
        let entry = entry.map_err(|error| io_error(path, error))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| io_error(&path, error))?;
        if kind.is_dir() {
            sync_tree(&path)?;
        } else if kind.is_file() {
            let file = openat(CWD, &path, input_flags(), Mode::empty())
                .map(File::from)
                .map_err(|error| io_error(&path, error.into()))?;
            file.sync_all().map_err(|error| io_error(&path, error))?;
        } else {
            return Err(rejected("generation changed before publication"));
        }
    }
    sync_directory(path)
}

fn sync_directory(path: &Path) -> Result<(), Error> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| io_error(path, error))
}

#[cfg(not(test))]
fn checkpoint(_: &str) {}

#[cfg(test)]
fn checkpoint(point: &str) {
    if std::env::var("AGENTPACK_TEST_PUBLICATION_KILL").as_deref() == Ok(point) {
        println!("publication checkpoint {point}");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsStr, path::Path};

    #[test]
    #[ignore = "started by the Linux Go publication fixture with a pinned PM library"]
    fn publication_child() {
        let project = std::env::var_os("AGENTPACK_TEST_PUBLICATION_PROJECT").unwrap();
        let generation = std::env::var_os("AGENTPACK_TEST_PUBLICATION_GENERATION").unwrap();
        let executable = std::env::var_os("AGENTPACK_TEST_PUBLICATION_EXECUTABLE").unwrap();
        let result = super::super::records::stage(
            Path::new(&project),
            Path::new(&project),
            OsStr::new(&generation),
            Some(Path::new(&executable)),
            true,
        );
        match result {
            Ok(()) => panic!("publication did not reach the crash checkpoint"),
            Err(super::Error::Unsupported(message) | super::Error::Refused(message)) => {
                panic!("{message}")
            }
        }
    }
}
