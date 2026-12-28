use super::generation::{self, Builder, LeasedPair, PUBLICATION_JOURNAL};
use super::{document, fsops, io_error, launch_state, records, rejected, unsupported, Error};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

// Keep this wire format in sync with paths.stagingPublication. Only the durable
// pointer decides which complete record set recovery must restore.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Journal {
    modes: String,
    old: String,
    next: String,
    previous_materialized: String,
    previous_launch: String,
    materialized: String,
    launch: String,
}

impl Journal {
    fn encode(&self) -> Result<String, Error> {
        serde_json::to_string(self)
            .map(|data| crate::pm::go_json_escapes(&data))
            .map_err(|error| rejected(error.to_string()))
    }

    fn validate(&self, state: &Path) -> Result<&Path, Error> {
        let error = || rejected("invalid staging publication journal");
        let modes = Path::new(&self.modes);
        let project = modes.parent().ok_or_else(error)?;
        let project_hash = state
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(error)?;
        let default_directory = format!("agentpack-{project_hash}");
        let project_name = project.file_name().and_then(|name| name.to_str());
        if !modes.is_absolute()
            || modes.components().any(|part| part == Component::ParentDir)
            || modes.components().collect::<PathBuf>().as_os_str() != modes.as_os_str()
            || modes.file_name().is_none_or(|name| name != "modes")
            || !(project_name == Some(default_directory.as_str())
                || (project_name == Some(project_hash)
                    && project
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|name| name == "projects")))
            || !generation::generation_name(&self.old)
            || !generation::generation_name(&self.next)
            || self.old == self.next
            || !valid_record(&self.previous_materialized, None)
            || !valid_record(&self.materialized, None)
            || (!self.previous_launch.is_empty()
                && !valid_record(&self.previous_launch, Some(&modes.join(&self.old))))
            || !valid_record(&self.launch, Some(&modes.join(&self.next)))
        {
            return Err(error());
        }
        Ok(modes)
    }

    fn records(&self) -> [(&'static str, &str, &str); 2] {
        [
            (
                records::RECORD,
                &self.previous_materialized,
                &self.materialized,
            ),
            (launch_state::RECORD, &self.previous_launch, &self.launch),
        ]
    }
}

fn valid_record(data: &str, root: Option<&Path>) -> bool {
    #[derive(Deserialize)]
    struct Record {
        digest: String,
        #[serde(default)]
        root: String,
    }
    let Ok(record) = serde_json::from_str::<Record>(data) else {
        return false;
    };
    match root {
        Some(root) => root.as_os_str() == record.root.as_str() && valid_digest(&record.digest),
        None => {
            record.root.is_empty()
                && record
                    .digest
                    .strip_prefix("sha256:")
                    .is_some_and(valid_digest)
        }
    }
}

// The caller holds the project mutation lock. The journal names the original
// staging root, which may differ from the one configured for this process.
pub(super) fn recover(state: &Path, owner: u32) -> Result<(), Error> {
    let journal_path = state.join(PUBLICATION_JOURNAL);
    let Some(data) = private_record(&journal_path, owner)? else {
        return Ok(());
    };
    let journal: Journal = serde_json::from_str(&data)
        .map_err(|error| rejected(format!("read interrupted staging publication: {error}")))?;
    if journal.encode()? != data {
        return Err(rejected("invalid staging publication journal"));
    }
    let modes = journal.validate(state)?;
    generation::private_dir(modes.parent().unwrap(), owner)?;
    generation::private_dir(modes, owner)?;
    let _guard = generation::exclusive(&modes.join("default.current.lock"), owner)?;
    let current = generation::read_pointer(modes, owner)?;
    let committed = current == journal.next;
    if !committed && current != journal.old {
        return Err(rejected(
            "staging pointer changed since interrupted publication",
        ));
    }
    generation::private_dir(&modes.join(current), owner)?;
    let mut changes = Vec::new();
    for (name, previous, next) in journal.records() {
        let path = state.join(name);
        let actual = private_record(&path, owner)?.unwrap_or_default();
        if actual != previous && actual != next {
            return Err(rejected(format!(
                "staging record changed since interrupted publication: {}",
                path.display()
            )));
        }
        let want = if committed { next } else { previous };
        if actual != want {
            changes.push((path, want));
        }
    }
    for (path, want) in changes {
        if want.is_empty() {
            fs::remove_file(&path).map_err(|error| io_error(&path, error))?;
            sync_directory(state)?;
        } else {
            replace(&mut Disk::default(), &path, want.as_bytes(), None)?;
        }
    }
    // A previous recovery may have stopped after a visible rename or unlink.
    sync_directory(state)?;
    sync_directory(modes)?;
    fs::remove_file(&journal_path).map_err(|error| io_error(&journal_path, error))?;
    sync_directory(state)
}

pub(super) fn publish(
    builder: &Builder,
    pair: &LeasedPair,
    materialized: &str,
    launch: &str,
) -> Result<(), Error> {
    let materialized_file = builder.state.join(records::RECORD);
    let launch_file = builder.state.join(launch_state::RECORD);
    let previous_materialized =
        private_record(&materialized_file, builder.owner)?.unwrap_or_default();
    let previous_launch = private_record(&launch_file, builder.owner)?.unwrap_or_default();
    if pair.active == pair.candidate {
        if previous_materialized == materialized && previous_launch == launch {
            return Ok(());
        }
        return Err(rejected(
            "active Claude generation has different publication records",
        ));
    }
    if !previous_launch.is_empty() && !valid_record(&previous_launch, Some(&pair.active)) {
        return Err(unsupported(
            "previous Claude launch state belongs to another generation",
        ));
    }
    if previous_materialized.is_empty() {
        return Err(rejected("active Claude materialization is missing"));
    }
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let journal = Journal {
        modes: builder
            .modes
            .to_str()
            .ok_or_else(|| unsupported("non-UTF-8 staging root"))?
            .into(),
        old: name(&pair.active),
        next: name(&pair.candidate),
        previous_materialized,
        previous_launch,
        materialized: materialized.to_owned(),
        launch: launch.to_owned(),
    };
    journal.validate(&builder.state)?;
    commit(&mut Disk::default(), &builder.state, &builder.modes, &journal)
}

fn current_name(modes: &Path, owner: u32) -> Result<String, Error> {
    if super::exists(&modes.join("default.current"))? {
        generation::read_pointer(modes, owner)
    } else {
        Ok(String::new())
    }
}

pub(super) fn recorded_root(data: &str, modes: &Path, component: &str) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Record {
        root: PathBuf,
    }
    let root = serde_json::from_str::<Record>(data).ok()?.root;
    let name = root.file_name()?.to_str()?;
    (root.as_os_str() == modes.join(name).as_os_str()
        && generation::matches_generation(name, component)
        && valid_record(data, Some(&root)))
    .then_some(root)
}

pub(super) fn publish_launch(
    builder: &Builder,
    root: &Path,
    materialized: String,
    launch: String,
) -> Result<(), Error> {
    let _guard = builder.publication_guard()?;
    let journal = Journal {
        modes: builder
            .modes
            .to_str()
            .ok_or_else(|| unsupported("non-UTF-8 staging root"))?
            .into(),
        old: current_name(&builder.modes, builder.owner)?,
        next: root.file_name().unwrap().to_str().unwrap().into(),
        previous_materialized: private_record(&builder.state.join(records::RECORD), builder.owner)?
            .unwrap_or_default(),
        previous_launch: private_record(&builder.state.join(launch_state::RECORD), builder.owner)?
            .unwrap_or_default(),
        materialized,
        launch,
    };
    if journal.old.is_empty()
        || journal.previous_materialized.is_empty()
        || (!journal.previous_launch.is_empty()
            && !valid_record(
                &journal.previous_launch,
                Some(&builder.modes.join(&journal.old)),
            ))
    {
        // Go's recovery journal requires an active generation with matching Claude records.
        // The build is already complete and synced when a new state first names it.
        sync_tree(root)?;
        sync_directory(&builder.modes)?;
        replace(
            &mut Disk::default(),
            &builder.state.join(records::RECORD),
            journal.materialized.as_bytes(),
            None,
        )?;
        replace(
            &mut Disk::default(),
            &builder.state.join(launch_state::RECORD),
            journal.launch.as_bytes(),
            None,
        )?;
        return replace(
            &mut Disk::default(),
            &builder.modes.join("default.current"),
            format!(
                "{}
",
                journal.next
            )
            .as_bytes(),
            None,
        );
    }
    journal.validate(&builder.state)?;
    commit(&mut Disk::default(), &builder.state, &builder.modes, &journal)
}

pub(super) fn publish_target(
    builder: &Builder,
    root: &Path,
    target: &str,
    record: &str,
    materialized: &str,
    launch: &str,
) -> Result<(), Error> {
    let materialized_name = format!("materialized-{}-{target}.json", builder.component);
    publish_generation(builder, root, &[(&materialized_name, materialized), (record, launch)], || Ok(()))
}

pub(super) fn publish_generation(
    builder: &Builder,
    root: &Path,
    records: &[(&str, &str)],
    finish: impl FnOnce() -> Result<(), String>,
) -> Result<(), Error> {
    let _guard = builder.publication_guard()?;
    sync_tree(root)?;
    sync_directory(&builder.modes)?;
    finish()?;
    for (name, data) in records {
        replace(&mut Disk::default(), &builder.state.join(name), data.as_bytes(), None)?;
    }
    let next = root.file_name().unwrap().to_str().unwrap();
    replace(&mut Disk::default(), &builder.pointer(), format!("{next}\n").as_bytes(), None)
}

pub(super) fn publish_managed(
    builder: &Builder, root: &Path, record: &str, launch: &str,
) -> Result<(), Error> {
    let _guard = builder.publication_guard()?;
    sync_tree(root)?;
    sync_directory(&builder.modes)?;
    replace(&mut Disk::default(), &builder.state.join(record), launch.as_bytes(), None)
}

pub(super) fn referenced(builder: &Builder, root: &Path, record: &str) -> bool {
    if builder.component == "default" && super::exists(&builder.state.join(PUBLICATION_JOURNAL)).unwrap_or(true) {
        return true;
    }
    match private_record(&builder.state.join(record), builder.owner) {
        Ok(record) => {
            record
                .and_then(|data| recorded_root(&data, &builder.modes, &builder.component))
                .as_deref()
                == Some(root)
        }
        Err(_) => true,
    }
}

fn commit(
    fs: &mut impl PublicationFs,
    state: &Path,
    modes: &Path,
    journal: &Journal,
) -> Result<(), Error> {
    let pointer = modes.join("default.current");
    let journal_file = state.join(PUBLICATION_JOURNAL);
    let data = journal.encode()?;
    fs.sync_tree(&modes.join(&journal.next))?;
    checkpoint("candidate-tree", "");
    fs.sync_dir(modes)?;
    checkpoint("before-journal", "");
    replace(fs, &journal_file, data.as_bytes(), Some("journal"))?;
    replace(
        fs,
        &state.join(records::RECORD),
        journal.materialized.as_bytes(),
        Some("materialized"),
    )?;
    replace(
        fs,
        &state.join(launch_state::RECORD),
        journal.launch.as_bytes(),
        Some("launch"),
    )?;
    replace(
        fs,
        &pointer,
        format!("{}\n", journal.next).as_bytes(),
        Some("pointer"),
    )?;
    fs.remove(&journal_file)?;
    checkpoint("journal-removed", "");
    fs.sync_dir(state)?;
    checkpoint("complete", "");
    Ok(())
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn private_record(path: &Path, owner: u32) -> Result<Option<String>, Error> {
    match path.symlink_metadata() {
        Ok(info)
            if fsops::private_record(path, &info, owner).map_err(|error| io_error(path, error))?
                && (1..=1 << 20).contains(&info.len()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, error)),
        _ => {
            return Err(rejected(format!(
                "unsafe staging record {}",
                path.display()
            )));
        }
    }
    let bytes = document(path)?.ok_or_else(|| rejected("staging record disappeared"))?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| rejected("non-UTF-8 staging record"))
}

trait PublicationFs {
    type Temp;

    fn write_temp(&mut self, path: &Path, bytes: &[u8]) -> Result<Self::Temp, Error>;
    fn sync_file(&mut self, file: &mut Self::Temp, path: &Path) -> Result<(), Error>;
    fn rename(&mut self, file: Self::Temp, path: &Path, no_replace: bool) -> Result<(), Error>;
    fn remove(&mut self, path: &Path) -> Result<(), Error>;
    fn sync_tree(&mut self, path: &Path) -> Result<(), Error>;
    fn sync_dir(&mut self, path: &Path) -> Result<(), Error>;
}

struct Disk(u32);

impl Default for Disk {
    fn default() -> Self {
        Self(0o600)
    }
}

impl PublicationFs for Disk {
    type Temp = tempfile::NamedTempFile;

    fn write_temp(&mut self, path: &Path, bytes: &[u8]) -> Result<Self::Temp, Error> {
        let parent = path.parent().unwrap();
        #[cfg(unix)]
        let temporary = tempfile::NamedTempFile::new_in(parent);
        #[cfg(windows)]
        let temporary = if self.0 == 0o600 {
            crate::platform::staging::private_temp(parent)
        } else {
            tempfile::NamedTempFile::new_in(parent)
        };
        let mut temporary = temporary.map_err(|error| io_error(path, error))?;
        #[cfg(unix)]
        fsops::set_mode(temporary.path(), self.0).map_err(|error| io_error(path, error))?;
        temporary.write_all(bytes).map_err(|error| io_error(path, error))?;
        Ok(temporary)
    }

    fn sync_file(&mut self, file: &mut Self::Temp, path: &Path) -> Result<(), Error> {
        file.as_file()
            .sync_all()
            .map_err(|error| io_error(path, error))
    }

    fn rename(&mut self, file: Self::Temp, path: &Path, no_replace: bool) -> Result<(), Error> {
        if no_replace {
            fsops::rename_noreplace(file.path(), path).map_err(|error| io_error(path, error))?;
        } else {
            #[cfg(unix)]
            file.persist(path).map_err(|error| io_error(path, error.error))?;
            #[cfg(windows)]
            fsops::rename_replace(file.path(), path).map_err(|error| io_error(path, error))?;
        }
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<(), Error> {
        fs::remove_file(path).map_err(|error| io_error(path, error))
    }

    fn sync_tree(&mut self, path: &Path) -> Result<(), Error> {
        sync_tree(path)
    }

    fn sync_dir(&mut self, path: &Path) -> Result<(), Error> {
        sync_directory(path)
    }
}

fn replace(
    fs: &mut impl PublicationFs,
    path: &Path,
    bytes: &[u8],
    point: Option<&str>,
) -> Result<(), Error> {
    replace_file(fs, path, bytes, point)?;
    fs.sync_dir(path.parent().unwrap())?;
    if let Some(point) = point {
        checkpoint(point, "");
    }
    Ok(())
}

fn replace_file(
    fs: &mut impl PublicationFs,
    path: &Path,
    bytes: &[u8],
    point: Option<&str>,
) -> Result<(), Error> {
    let mut file = fs.write_temp(path, bytes)?;
    fs.sync_file(&mut file, path)?;
    if let Some(point) = point {
        checkpoint(point, "-synced");
    }
    fs.rename(file, path, point == Some("journal"))?;
    if let Some(point) = point {
        checkpoint(point, "-renamed");
    }
    Ok(())
}

// The caller holds publication guards and flushes every changed parent before releasing them.
pub(super) fn write_pending_document(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Error> {
    replace_file(&mut Disk(mode), path, bytes, None)
}

pub(super) fn prepare_pointer(path: &Path, bytes: &[u8], mode: u32) -> Result<tempfile::NamedTempFile, Error> {
    let mut disk = Disk(mode);
    let mut pending = disk.write_temp(path, bytes)?;
    disk.sync_file(&mut pending, path)?;
    Ok(pending)
}

pub(super) fn install_pointer(path: &Path, pending: tempfile::NamedTempFile) -> Result<(), Error> {
    Disk::default().rename(pending, path, false)
}

pub(super) fn write_document(path: &Path, bytes: Option<&[u8]>, mode: u32) -> Result<(), Error> {
    let parent = path.parent().unwrap();
    if let Some(bytes) = bytes {
        return replace(&mut Disk(mode), path, bytes, None);
    } else {
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(io_error(path, error)),
        }
    }
    sync_directory(parent)
}

/// Flushes a tree from leaves to root; `sync_directory` of its root last makes all of it durable.
pub(super) fn sync_tree(path: &Path) -> Result<(), Error> {
    sync_entries(path)?;
    sync_directory(path)
}

fn sync_entries(path: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(path).map_err(|error| io_error(path, error))? {
        let entry = entry.map_err(|error| io_error(path, error))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| io_error(&path, error))?;
        if kind.is_dir() {
            sync_entries(&path)?;
            #[cfg(unix)]
            fsops::sync_entry(&path).map_err(|error| io_error(&path, error))?;
            #[cfg(windows)]
            sync_directory(&path)?;
        } else if kind.is_file() {
            fsops::sync_entry(&path).map_err(|error| io_error(&path, error))?;
        } else if !kind.is_symlink() {
            return Err(rejected("generation changed before publication"));
        }
    }
    Ok(())
}

pub(super) fn sync_trees<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<(), Error> {
    let roots = roots.collect::<Vec<_>>();
    // Each tree is flushed from leaves to root. The caller publishes after all trees finish.
    let chunk_size = roots.len().div_ceil(4).max(1);
    let flush = |roots: &[&Path]| roots.iter().try_for_each(|path| sync_tree(path));
    std::thread::scope(|scope| {
        let mut chunks = roots.chunks(chunk_size);
        let Some(first) = chunks.next() else {
            return Ok(());
        };
        let workers = chunks
            .map(|chunk| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, || flush(chunk))
                    .map_err(|error| rejected(format!("start generation flush: {error}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut result = flush(first);
        for worker in workers {
            let flushed = worker.join().map_err(|_| rejected("generation flush failed"))?;
            result = result.and(flushed);
        }
        result
    })
}

pub(super) fn sync_directory(path: &Path) -> Result<(), Error> {
    fsops::sync_dir(path).map_err(|error| io_error(path, error))
}

#[cfg(not(test))]
fn checkpoint(_: &str, _: &str) {}

#[cfg(test)]
fn checkpoint(point: &str, suffix: &str) {
    if std::env::var("AGENTPACK_TEST_PUBLICATION_KILL").as_deref()
        == Ok(&format!("{point}{suffix}"))
    {
        println!("publication checkpoint {point}{suffix}");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, ffi::OsStr};

    // Power loss drops dirty inode contents and dirty directory entries independently.
    struct PowerCut {
        steps_left: usize,
        cached: BTreeMap<PathBuf, Option<Vec<u8>>>,
        durable: BTreeMap<PathBuf, Option<Vec<u8>>>,
        candidate: PathBuf,
        tree_synced: bool,
        candidate_durable: bool,
    }

    impl PowerCut {
        fn step(&mut self) -> Result<(), Error> {
            self.steps_left = self
                .steps_left
                .checked_sub(1)
                .ok_or_else(|| rejected("power lost"))?;
            Ok(())
        }
    }

    impl PublicationFs for PowerCut {
        type Temp = (Vec<u8>, bool);

        fn write_temp(&mut self, _: &Path, bytes: &[u8]) -> Result<Self::Temp, Error> {
            self.step()?;
            Ok((bytes.to_vec(), false))
        }

        fn sync_file(&mut self, file: &mut Self::Temp, _: &Path) -> Result<(), Error> {
            self.step()?;
            file.1 = true;
            Ok(())
        }

        fn rename(&mut self, file: Self::Temp, path: &Path, no_replace: bool) -> Result<(), Error> {
            self.step()?;
            if no_replace {
                assert!(!self.cached.contains_key(path));
            }
            self.cached.insert(
                path.to_owned(),
                Some(if file.1 { file.0 } else { Vec::new() }),
            );
            Ok(())
        }

        fn remove(&mut self, path: &Path) -> Result<(), Error> {
            self.step()?;
            self.cached.insert(path.to_owned(), None);
            Ok(())
        }

        fn sync_tree(&mut self, path: &Path) -> Result<(), Error> {
            self.step()?;
            assert_eq!(path, self.candidate);
            self.tree_synced = true;
            Ok(())
        }

        fn sync_dir(&mut self, path: &Path) -> Result<(), Error> {
            self.step()?;
            for (file, bytes) in &self.cached {
                if file.parent() == Some(path) {
                    self.durable.insert(file.clone(), bytes.clone());
                }
            }
            if self.candidate.parent() == Some(path) {
                self.candidate_durable = self.tree_synced;
            }
            Ok(())
        }
    }

    fn write_private(path: &Path, bytes: &[u8]) {
        use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
        OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    #[test]
    fn publication_recovers_after_each_power_cut() {
        let owner = rustix::process::geteuid().as_raw();
        for cut in 0..=20 {
            let root = tempfile::tempdir().unwrap();
            let state = root.path().join("project-hash");
            let modes = root.path().join("projects/project-hash/modes");
            let old = "default-g-1";
            let next = "default-g-2";
            fs::create_dir(&state).unwrap();
            fs::create_dir_all(modes.join(old)).unwrap();
            write_private(&modes.join("default.current.lock"), b"");
            let materialized = |hex: &str| format!("{{\"digest\":\"sha256:{}\"}}", hex.repeat(64));
            let journal = Journal {
                modes: modes.to_str().unwrap().into(),
                old: old.into(),
                next: next.into(),
                previous_materialized: materialized("a"),
                previous_launch: String::new(),
                materialized: materialized("b"),
                launch: serde_json::json!({"digest": "c".repeat(64), "root": modes.join(next)})
                    .to_string(),
            };
            let pointer = modes.join("default.current");
            let previous = BTreeMap::from([
                (pointer.clone(), Some(format!("{old}\n").into_bytes())),
                (
                    state.join(records::RECORD),
                    Some(journal.previous_materialized.as_bytes().to_vec()),
                ),
            ]);
            let mut disk = PowerCut {
                steps_left: cut,
                cached: previous.clone(),
                durable: previous,
                candidate: modes.join(next),
                tree_synced: false,
                candidate_durable: false,
            };
            assert_eq!(
                commit(&mut disk, &state, &modes, &journal).is_ok(),
                cut == 20
            );
            let committed = cut >= 18;
            if disk
                .durable
                .get(&state.join(PUBLICATION_JOURNAL))
                .is_some_and(Option::is_some)
            {
                assert!(
                    disk.candidate_durable,
                    "cut {cut} lost the prepared generation"
                );
            }
            if disk.candidate_durable {
                fs::create_dir(&disk.candidate).unwrap();
            }
            for (path, bytes) in disk.durable {
                if let Some(bytes) = bytes {
                    write_private(&path, &bytes);
                }
            }
            for _ in 0..2 {
                recover(&state, owner).unwrap_or_else(|err| panic!("cut {cut}: {err:?}"));
            }
            let want_root = if committed { next } else { old };
            assert_eq!(
                generation::read_pointer(&modes, owner).unwrap(),
                want_root,
                "cut {cut}"
            );
            for (name, previous, next) in journal.records() {
                let expected = if committed { next } else { previous };
                assert_eq!(
                    private_record(&state.join(name), owner)
                        .unwrap()
                        .as_deref()
                        .unwrap_or_default(),
                    expected,
                    "cut {cut} at {name}"
                );
            }
            assert!(!state.join(PUBLICATION_JOURNAL).exists(), "cut {cut}");
        }
    }

    #[test]
    #[ignore = "started by the Linux Go publication fixture after killing the publisher"]
    fn publication_reader_child() {
        let home = std::env::var_os("AGENTPACK_HOME").unwrap();
        let hash = std::env::var("AGENTPACK_TEST_PUBLICATION_PROJECT_HASH").unwrap();
        let owner = rustix::process::geteuid().as_raw();
        assert!(
            super::generation::lock_publication_reader(Path::new(&home), &hash, owner)
                .unwrap()
                .is_some()
        );
    }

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
