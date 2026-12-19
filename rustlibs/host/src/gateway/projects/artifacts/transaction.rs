use super::{
    git,
    moves::{BLOCKED, CONFLICT, DefinitionFile, File, STALE},
    snapshot::Snapshot,
    worktree, *,
};
use crate::{cli::definition::mode::{ModeDefinition, Selection}, pm::frozen::{self, DefinitionBytes, PublicationFile}};
use std::{cell::RefCell, fs, io};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Destination {
    pub checkout: PathBuf,
    pub root: PathBuf,
    pub identity: String,
    pub folded: bool,
    #[serde(default)]
    pub parent: String,
    #[serde(default)]
    pub row: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Record {
    pub version: u8,
    pub directory: Destination,
    pub operation: String,
    pub request: String,
    pub review: String,
    pub head: String,
    pub phase: String,
    pub returning: bool,
    pub receipt: String,
    pub package: Value,
    pub items: Vec<saved::Item>,
    pub files: Vec<File>,
    pub modes: Vec<String>,
    pub index_before: String,
    pub index_after: String,
    pub before: [DefinitionFile; 2],
    #[serde(default)]
    pub after: [DefinitionFile; 2],
    #[serde(default)]
    pub closing_receipt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publication: Vec<PublicationFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktree: Vec<worktree::Edit>,
}

impl Record {
    pub(super) fn result(&self) -> Result<Value, Failure> {
        if self.returning {
            return Ok(serde_json::json!({"restored":true,"paths":self.paths()}));
        }
        let mut offer = self.package.clone();
        let body = offer.as_object_mut().ok_or(STALE)?;
        body.insert("extracted".into(), true.into());
        body.insert("receipt".into(), self.receipt.clone().into());
        Ok(offer)
    }

    pub(super) fn paths(&self) -> Vec<String> {
        self.files.iter().map(|file| file.path.clone()).collect()
    }

    pub(super) fn committed(&self) -> bool {
        matches!(self.phase.as_str(), "reload" | "done")
    }

    fn write(&self, home: &Path) -> Result<(), Failure> {
        let path = receipt_path(home, &self.directory.checkout, &self.operation);
        pack::private_dir(path.parent().ok_or(UNAVAILABLE)?).map_err(|_| UNAVAILABLE)?;
        let body = json_string(self)?;
        if body.len() > LIMIT as usize {
            return Err((413, "Artifact transaction exceeds the Library size limit."));
        }
        pack::journal::publish(&path, body.as_bytes(), 0o600)
    }

    fn guard(&self, home: &Path, active: bool) -> Result<(), Failure> {
        for root in [&self.directory.root, &self.directory.checkout]
            .into_iter()
            .take(if self.directory.folded { 2 } else { 1 })
        {
            let path = checkout::journal_path(home, root);
            match checkout::metadata(&path, LIMIT) {
                Ok(data) => {
                    let value: Value = serde_json::from_slice(&data).map_err(|_| STALE)?;
                    if value["project"].as_str().map(Path::new) != Some(root.as_path())
                        || value["artifact_operation"] != self.operation
                    {
                        return Err(STALE);
                    }
                    if !active {
                        pack::journal::remove(&path)?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    if active {
                        pack::private_dir(path.parent().ok_or(UNAVAILABLE)?)
                            .map_err(|_| UNAVAILABLE)?;
                        let marker =
                            serde_json::json!({"project":root,"artifact_operation":self.operation});
                        pack::journal::publish(&path, json_string(marker)?.as_bytes(), 0o600)?;
                    }
                }
                Err(_) => return Err(STALE),
            }
        }
        Ok(())
    }

    fn check_checkout(&self) -> Result<(), Failure> {
        if folder_key(&self.directory.checkout)? != self.directory.identity
            || checkout::git(&self.directory.checkout, &["rev-parse", "--verify", "HEAD"])
                .is_none_or(|head| head.trim() != self.head)
        {
            return Err(STALE);
        }
        Ok(())
    }

    fn projection(
        &self,
        candidate: &frozen::PreparedPublication,
        manifest: &[u8],
    ) -> Result<(), Failure> {
        if self.returning {
            return Ok(());
        }
        #[derive(Default, Deserialize)]
        struct Modes {
            #[serde(default)]
            modes: BTreeMap<String, ModeDefinition>,
        }
        let proposed: Modes = toml_edit::de::from_slice(manifest).map_err(|_| BLOCKED)?;
        let before: Modes = self.before[0].bytes.as_deref().map(toml_edit::de::from_slice)
            .transpose().map_err(|_| BLOCKED)?.unwrap_or_default();
        let module = self.package["module"].as_str().ok_or(BLOCKED)?;
        let named = self.files.iter().any(|file| is_named(&file.source));
        let mut codex = named.then(|| crate::libraries::load_pinned("harness_codex")?.allocate())
            .transpose().map_err(|_| BLOCKED)?;
        let mut files = BTreeMap::new();
        for (file, edit) in self.files.iter().zip(&self.worktree) {
            if file.path != edit.path {
                return Err(STALE);
            }
            files.insert(&file.path, (&file.source, &edit.bytes, file.mode));
        }
        if files.len() != self.files.len() {
            return Err(STALE);
        }
        for mode in candidate.modes() {
            let original = Selection::new(before.modes.get(&mode.mode)).map_err(|_| BLOCKED)?;
            let proposed = Selection::new(proposed.modes.get(&mode.mode)).map_err(|_| BLOCKED)?;
            let mut visible = BTreeMap::new();
            for (checkout, (source, _, _)) in &files {
                let selected = checkout.starts_with(".claude/") || checkout.strip_prefix(".agents/")
                    .is_some_and(|path| original.authored(path));
                *visible.entry(source).or_insert(false) |= selected;
            }
            for (source, bytes, permissions) in files.values() {
                let expected = visible[source];
                if expected != proposed.package(module, source) {
                    return Err(CONFLICT);
                }
                if !expected {
                    continue;
                }
                let path = Path::new(source);
                let executable = permissions & 0o111 != 0;
                for (target, root) in mode.roots() {
                    if is_named(source) {
                        let outputs = frozen::named::render(
                            target, path, bytes, executable, true, codex.as_mut(), None,
                        ).map_err(|_| BLOCKED)?;
                        if outputs.warning {
                            return Err(CONFLICT);
                        }
                        for output in outputs.files {
                            verify_staged(root, &output.path, &output.bytes, output.executable)?;
                        }
                    } else if path.file_name().is_some_and(|name| name == "SKILL.md") && path.components().count() == 3 {
                        let folder = path.parent().and_then(Path::file_name).and_then(|name| name.to_str()).ok_or(BLOCKED)?;
                        let rendered = frozen::named::render_skill(target, bytes, folder).map_err(|_| BLOCKED)?;
                        verify_staged(root, path, rendered.as_bytes(), false)?;
                    } else {
                        verify_staged(root, path, bytes, executable)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn is_named(path: &str) -> bool {
    path.starts_with("commands/") || path.starts_with("agents/")
}

fn verify_staged(root: &Path, path: &Path, bytes: &[u8], executable: bool) -> Result<(), Failure> {
    let (actual, mode) = tree::read(root, path, bytes.len()).map_err(|_| BLOCKED)?;
    if actual != bytes || mode != executable {
        return Err(BLOCKED);
    }
    Ok(())
}

const LIMIT: u64 = 16 << 20;

pub(super) fn lock(home: &Path, directory: &Path) -> Result<fs::File, Failure> {
    checkout::lock_definition(home, &directory.join(".git/agentpack-artifact-lock"), true)
        .map_err(|_| STALE)
}

pub(super) fn recover(
    g: &mut Gateway,
    directory: &Path,
    root: &Path,
    operation: &str,
    request: &str,
    review: &str,
) -> Result<Option<Value>, Failure> {
    let home = g.archive.home;
    for path in [root, directory] {
        let data = match checkout::metadata(&checkout::journal_path(home, path), LIMIT) {
            Ok(data) => data,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(STALE),
        };
        let marker: Value = serde_json::from_slice(&data).map_err(|_| STALE)?;
        let Some(other) = marker["artifact_operation"].as_str() else {
            return Err(STALE);
        };
        if other != operation {
            let record = read_receipt(home, directory, other)?.ok_or(STALE)?;
            let (request, review) = (record.request.clone(), record.review.clone());
            replay(g, record, root, &request, &review)?;
        }
    }
    match read_receipt(home, directory, operation)? {
        Some(record) => replay(g, record, root, request, review),
        None => Ok(None),
    }
}

fn receipt_path(home: &Path, checkout: &Path, operation: &str) -> PathBuf {
    home.join("registry/transactions/artifacts")
        .join(snapshot::sha256(checkout.to_string_lossy().as_bytes()))
        .join(format!("{operation}.json"))
}

pub(super) fn receipts(home: &Path, directory: &Path) -> Result<Vec<Record>, Failure> {
    let path = receipt_path(home, directory, "");
    let entries = match fs::read_dir(path.parent().ok_or(STALE)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(STALE),
    };
    let mut records = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| STALE)?;
        let name = entry.file_name();
        if let Some(operation) = name.to_str().and_then(|name| name.strip_suffix(".json")) {
            match read_receipt(home, directory, operation) {
                Ok(Some(record)) if record.committed() => records.push(record),
                Ok(_) | Err(STALE) => (),
                Err(error) => return Err(error),
            }
        }
    }
    let closed = records
        .iter()
        .filter(|record| record.returning)
        .map(|record| record.closing_receipt.clone())
        .collect::<std::collections::BTreeSet<_>>();
    records.retain(|record| !record.returning && !closed.contains(&record.receipt));
    records.sort_by(|a, b| a.receipt.cmp(&b.receipt));
    Ok(records)
}

pub(super) fn read_receipt(
    home: &Path,
    directory: &Path,
    operation: &str,
) -> Result<Option<Record>, Failure> {
    if moves::operation(operation).as_deref() != Some(operation) {
        return Err(STALE);
    }
    let path = receipt_path(home, directory, operation);
    let data = match checkout::metadata(&path, LIMIT) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(STALE),
    };
    let record: Record = serde_json::from_slice(&data).map_err(|_| STALE)?;
    if record.version != 1
        || record.operation != operation
        || record.directory.checkout != directory
        || record.directory.identity != folder_key(directory)?
        || record.files.is_empty()
        || record.files.len() > tree::MAX_FILES
        || record
            .files
            .windows(2)
            .any(|pair| pair[0].path >= pair[1].path)
        || record.files.iter().any(|file| {
            !tree::portable(&file.path) || !tree::portable(&file.source) || file.mode > 0o777
        })
    {
        return Err(STALE);
    }
    Ok(Some(record))
}

pub(super) fn apply(
    g: &mut Gateway,
    record: Record,
    pm: &mut Handle,
    proposed: [Vec<u8>; 2],
) -> Result<Value, Failure> {
    let home = g.archive.home;
    let root = record.directory.root.clone();
    let directory = record.directory.checkout.clone();
    let paths = record.paths();
    if record.directory.folded {
        pack::private_dir(&root).map_err(|_| UNAVAILABLE)?;
    }
    record.check_checkout()?;
    let record = RefCell::new(record);
    let borrowed = record.borrow();
    let files = worktree::Files::for_operation(
        &directory,
        &borrowed.operation,
        &borrowed.worktree,
        borrowed.returning,
    )?;
    if let Err(failure) = files.prepare() {
        files.discard()?;
        return Err(failure);
    }
    let projection = files.projection();
    // The staging code reads the prepared files. The journal requires them to be durable.
    let candidate = std::thread::scope(|scope| {
        let synced = std::thread::Builder::new()
            .spawn_scoped(scope, || files.flush_backup())
            .map_err(|_| STALE)?;
        let candidate = frozen::prepare_publication(
            pm,
            &root,
            &directory,
            DefinitionBytes {
                manifest: &proposed[0],
                lock: &proposed[1],
            },
            &borrowed.modes,
            &projection,
        )
        .map_err(|_| BLOCKED)
        .and_then(|candidate| {
            borrowed.projection(&candidate, &proposed[0])?;
            Ok(candidate)
        });
        let synced = synced.join().map_err(|_| STALE)?;
        candidate.and_then(|candidate| synced.map(|()| candidate))
    });
    let candidate = match candidate {
        Ok(candidate) => candidate,
        Err(failure) => {
            files.discard()?;
            return Err(failure);
        }
    };
    drop(borrowed);
    let _checkout = (root != directory)
        .then(|| checkout::mutation_lock(home, &directory))
        .transpose()
        .map_err(|_| STALE)?;
    let failure = std::cell::Cell::new(None);
    let outcome = candidate.commit(
        |publication| {
            let mut plan = record.borrow_mut();
            let result = (|| {
                plan.check_checkout()?;
                let worktree = worktree::Files::for_operation(
                    &directory,
                    &plan.operation,
                    &plan.worktree,
                    plan.returning,
                )?;
                worktree.check(!plan.returning)?;
                if git::selected_index(&directory, &paths)? != plan.index_before
                    || publication
                        .iter()
                        .take(2)
                        .zip(&plan.before)
                        .any(|(file, before)| file.before != before.bytes)
                {
                    return Err(STALE);
                }
                plan.phase = "prepared".into();
                plan.publication = publication.to_vec();
                for (after, file) in plan.after.iter_mut().zip(publication) {
                    *after = DefinitionFile {
                        bytes: Some(file.after.clone()),
                        mode: file.mode,
                    };
                }
                plan.write(home)?;
                plan.guard(home, true)?;
                let worktree = worktree::Files::for_operation(
                    &directory,
                    &plan.operation,
                    &plan.worktree,
                    plan.returning,
                )?;
                worktree.change(plan.returning)?;
                git::change_index(&directory, &paths, &plan.index_before, &plan.index_after)?;
                checkpoint("index");
                Ok::<_, Failure>(())
            })();
            result.map_err(|error| {
                failure.set(Some(error));
                error.1.into()
            })
        },
        |restored| {
            let mut plan = record.borrow_mut();
            if plan.phase != "prepared" || !restored {
                return Ok(());
            }
            rollback_checkout(&plan)
                .and_then(|_| {
                    plan.phase = "rolled_back".into();
                    plan.write(home)?;
                    plan.guard(home, false)
                })
                .map_err(|error| error.1.into())
        },
    );
    let mut record = record.into_inner();
    if outcome.is_err() {
        if matches!(record.phase.as_str(), "" | "rolled_back") {
            worktree::Files::for_operation(
                &directory,
                &record.operation,
                &record.worktree,
                record.returning,
            )?
            .discard()?;
        }
        return Err(failure.get().unwrap_or(BLOCKED));
    }
    checkpoint("published");
    record.phase = "publish".into();
    record.write(home)?;
    drop(_checkout);
    complete(g, &mut record)?;
    record.result()
}

fn rollback_checkout(record: &Record) -> Result<(), Failure> {
    record.check_checkout()?;
    let directory = &record.directory.checkout;
    let paths = record.paths();
    let current = git::selected_index(directory, &paths)?;
    if current != record.index_before && current != record.index_after {
        return Err(STALE);
    }
    worktree::Files::for_operation(
        directory,
        &record.operation,
        &record.worktree,
        record.returning,
    )?
    .change(!record.returning)?;
    git::change_index(directory, &paths, &record.index_after, &record.index_before)
}

fn complete(g: &mut Gateway, record: &mut Record) -> Result<(), Failure> {
    let home = g.archive.home;
    let directory = &record.directory;
    if record.phase == "publish" {
        let live = Snapshot::read(&directory.root)?;
        if live.manifest != record.after[0].bytes
            || live.lock != record.after[1].bytes
            || git::selected_index(&directory.checkout, &record.paths())? != record.index_after
        {
            return Err(STALE);
        }
        worktree::Files::for_operation(
            &directory.checkout,
            &record.operation,
            &record.worktree,
            record.returning,
        )?
        .check(record.returning)?;
        if directory.folded {
            let _guard =
                checkout::lock_definition(home, &directory.root, true).map_err(|_| STALE)?;
            let node = mesh::node_id(g.db)?;
            let key = checkout::key(&directory.checkout, &node).ok_or(STALE)?;
            if directory.row["Key"] != key {
                return Err(STALE);
            }
            let id = directory.row["AgentpackID"]
                .as_str()
                .ok_or(STALE)?
                .to_owned();
            let name = directory
                .checkout
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("agentpack");
            let input = super::super::library::capture::Input {
                agentpack_id: id.clone(),
                name: name.into(),
                directory: directory.checkout.to_string_lossy().into_owned(),
                parent_revision: Some(directory.parent.clone()).filter(|parent| !parent.is_empty()),
                ..Default::default()
            };
            let captured = super::super::library::capture::capture(
                g.db,
                &directory.root,
                &node,
                &input,
                None,
            )?;
            let snapshot = pack::journal::Journal::from_snapshot(
                &directory.root,
                Snapshot::read(&directory.root)?,
            )?;
            pack::moves::publish_mirror(
                g.db,
                &directory.root,
                &snapshot,
                &captured.revision.id,
                &key,
                &id,
                &captured.agentpack.name,
                "agentpack",
            )?;
            pack::bind_project(
                g.db,
                home,
                &directory.root,
                &directory.checkout,
                &node,
                &key,
            )?;
        }
        record.phase = "reload".into();
        record.write(home)?;
        g.events.emit(events::Message::topic("projects"));
    }
    record.guard(home, false)?;
    worktree::Files::for_operation(
        &directory.checkout,
        &record.operation,
        &record.worktree,
        record.returning,
    )?
    .discard()?;
    super::super::package_edit::reload(g, Some(directory.root.clone()), false)?;
    record.phase = "done".into();
    record.write(home)
}

pub(super) fn replay(
    g: &mut Gateway,
    mut record: Record,
    root: &Path,
    request: &str,
    review: &str,
) -> Result<Option<Value>, Failure> {
    if record.directory.root != root
        || record.request != request
        || (!review.is_empty() && record.review != review)
    {
        return Err(STALE);
    }
    let home = g.archive.home;
    if record.phase == "prepared" {
        recover_prepared(home, root, &mut record)?;
    }
    if record.phase == "rolled_back" {
        record.guard(home, false)?;
        worktree::Files::for_operation(
            &record.directory.checkout,
            &record.operation,
            &record.worktree,
            record.returning,
        )?
        .discard()?;
        return Ok(None);
    }
    if matches!(record.phase.as_str(), "publish" | "reload") {
        complete(g, &mut record)?;
    }
    if record.phase != "done" {
        return Err(STALE);
    }
    if review.is_empty() {
        Ok(Some(
            serde_json::json!({"preview_digest":record.review,"paths":record.paths(),"package_name":record.package["name"],"definition":if record.directory.folded { "folded" } else { "repo" },"modes":record.modes}),
        ))
    } else {
        record.result().map(Some)
    }
}

fn recover_prepared(home: &Path, root: &Path, record: &mut Record) -> Result<(), Failure> {
    let _root = checkout::lock_definition(home, root, true).map_err(|_| STALE)?;
    let _checkout = record
        .directory
        .folded
        .then(|| checkout::lock_definition(home, &record.directory.checkout, true))
        .transpose()
        .map_err(|_| STALE)?;
    let committed =
        frozen::recover_publication(root, &record.modes, &record.publication, |complete| {
            let result = if complete {
                let directory = &record.directory.checkout;
                record.check_checkout().and_then(|_| {
                    if git::selected_index(directory, &record.paths())? != record.index_after {
                        return Err(STALE);
                    }
                    worktree::Files::for_operation(
                        directory,
                        &record.operation,
                        &record.worktree,
                        record.returning,
                    )?
                    .check(record.returning)
                })
            } else {
                rollback_checkout(record)
            };
            result.map_err(|error| error.1.into())
        })
        .map_err(|_| STALE)?;
    record.phase = if committed { "publish" } else { "rolled_back" }.into();
    record.write(home)
}

#[cfg(not(test))]
fn checkpoint(_: &str) {}

#[cfg(test)]
fn checkpoint(point: &str) {
    if std::env::var("AGENTPACK_TEST_ARTIFACT_KILL").as_deref() == Ok(point) {
        use std::io::Write;
        println!("artifact move checkpoint {point}");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }
}

#[cfg(test)]
mod tests;
