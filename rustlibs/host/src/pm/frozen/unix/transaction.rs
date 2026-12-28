use super::authored::FutureAuthored;
use super::generation::{Builder, Reservation};
use super::{
    document, fsops, io_error, launch, provenance, publication, rejected, staging_pm, sync, Error,
};
use crate::cli::definition::mode_component;
use crate::launch::staging::{ModeStage, StagedHarnesses};
use crate::libraries::Handle;
use crate::pm::frozen::launch_error;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub struct DefinitionBytes<'a> {
    pub manifest: &'a [u8],
    pub lock: &'a [u8],
}

/// The exact files covered by checkout recovery, in publication order.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct PublicationFile {
    pub path: PathBuf,
    #[serde(with = "opt_base64_bytes")]
    pub before: Option<Vec<u8>>,
    #[serde(with = "base64_bytes")]
    pub after: Vec<u8>,
    pub mode: u32,
}

/// The caller holds the definition lock and keeps its guard journal until the
/// checkout and the pointer writes have settled to the same side.
pub fn recover_publication(
    definition: &Path,
    modes: &[String],
    files: &[PublicationFile],
    reconcile_checkout: impl FnOnce(bool) -> Result<(), String>,
) -> Result<bool, String> {
    recover(definition, modes, files, reconcile_checkout).map_err(launch_error)
}

fn recover(
    definition: &Path,
    modes: &[String],
    files: &[PublicationFile],
    reconcile_checkout: impl FnOnce(bool) -> Result<(), String>,
) -> Result<bool, Error> {
    use super::generation::{locations, open_lock};
    let (_, state, staging) = locations(definition)?;
    let owner = fsops::owner();
    let mut components: Vec<_> = modes.iter().map(|mode| mode_component(mode)).collect();
    components.sort_unstable();
    if components.is_empty() || components.windows(2).any(|two| two[0] == two[1]) {
        return Err(rejected("invalid publication modes"));
    }
    let mut paths = vec![definition.join("agentpack.toml"), definition.join("pack.lock")];
    let mut guards = Vec::new();
    let mut pointer_guards = Vec::new();
    for mode in &components {
        guards.push(state.join(format!("staging-{mode}.lock")));
        let current = staging.join(format!("{mode}.current"));
        let codex = state.join("codex-generations").join(format!("{mode}.current"));
        pointer_guards.push(current.with_extension("current.lock"));
        pointer_guards.push(codex.with_extension("current.lock"));
        paths.extend([codex.with_extension("stage"), codex, current]);
    }
    if files.len() != paths.len() || files.iter().zip(&paths).any(|(file, path)| &file.path != path || file.mode > 0o777) {
        return Err(rejected("invalid publication journal"));
    }
    let _locks = guards.iter().chain(&pointer_guards).map(|path| {
        let lock = open_lock(path, owner, false)?;
        lock.lock().map_err(|error| io_error(path, error))?;
        Ok(lock)
    }).collect::<Result<Vec<_>, Error>>()?;
    let mut complete = true;
    for file in files {
        let current = document(&file.path)?;
        if current.as_deref() == Some(&file.after) {
            continue;
        }
        if current != file.before {
            return Err(rejected("publication changed after interruption"));
        }
        complete = false;
    }
    reconcile_checkout(complete)?;
    if !complete {
        for file in files.iter().rev() {
            if document(&file.path)? != file.before {
                publication::write_document(&file.path, file.before.as_deref(), file.mode)?;
            }
        }
    }
    Ok(complete)
}

impl PublicationFile {
    fn capture(path: PathBuf, after: Vec<u8>, default_mode: u32) -> Result<Self, Error> {
        let before = document(&path)?;
        #[cfg(unix)]
        let mode = if before.is_some() {
            fsops::permissions(&fs::symlink_metadata(&path).map_err(|error| io_error(&path, error))?) & 0o777
        } else {
            default_mode
        };
        #[cfg(windows)]
        let mode = default_mode;
        Ok(Self {
            path,
            before,
            after,
            mode,
        })
    }

    fn ensure_unchanged(&self) -> Result<(), Error> {
        if document(&self.path)? != self.before {
            return Err(rejected(format!(
                "{} changed before publication",
                self.path.display()
            )));
        }
        Ok(())
    }
}

pub struct PreparedMode {
    pub mode: String,
    pub root: PathBuf,
    pub inventory: Vec<u8>,
    pub digest: String,
    builder: Builder,
    reservation: Option<Reservation>,
    harnesses: Option<StagedHarnesses>,
}

impl PreparedMode {
    pub fn roots(&self) -> &[(&'static str, PathBuf)] {
        &self.harnesses.as_ref().unwrap().roots
    }

    fn verify(&self, pm: &mut Handle, project_agents: &Path) -> Result<(), Error> {
        let inventory = launch::inventory(
            pm,
            project_agents,
            self.roots()
                .iter()
                .map(|(target, path)| (*target, path.as_path())),
        )?;
        let recorded = document(&self.root.join(".staged.json"))?;
        if inventory != self.inventory || recorded.as_deref() != Some(self.inventory.as_slice()) {
            return Err(rejected(format!(
                "candidate generation changed for mode {:?}",
                self.mode
            )));
        }
        Ok(())
    }

    fn retain(&mut self) {
        let harnesses = self.harnesses.as_mut().unwrap();
        harnesses.codex.retain();
        harnesses.retain_grok();
        self.reservation.take();
    }
}

impl Drop for PreparedMode {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            if reservation.discard().is_err() {
                crate::state::obs::command_failure(&["stage-publication".into()]);
            }
        }
    }
}

pub struct PreparedPublication {
    definition_root: PathBuf,
    workspace: PathBuf,
    future: Option<FutureAuthored>,
    definition: Vec<PublicationFile>,
    modes: Vec<PreparedMode>,
}

/// Authored edits use workspace-relative skill files. Additions must keep the
/// candidate inode when apply_checkout installs the new file.
pub fn prepare_publication(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    proposed: DefinitionBytes<'_>,
    modes: &[String],
    authored: &BTreeMap<PathBuf, Option<PathBuf>>,
) -> Result<PreparedPublication, String> {
    prepare(pm, definition, workspace, proposed, modes, authored).map_err(launch_error)
}

fn prepare(
    pm: &mut Handle,
    definition: &Path,
    workspace: &Path,
    proposed: DefinitionBytes<'_>,
    modes: &[String],
    authored: &BTreeMap<PathBuf, Option<PathBuf>>,
) -> Result<PreparedPublication, Error> {
    let mut ordered = BTreeMap::new();
    for mode in modes {
        if mode.is_empty() || ordered.insert(mode_component(mode), mode).is_some() {
            return Err(rejected(
                "publication requires distinct nonempty mode names",
            ));
        }
    }
    let Some((first, _)) = ordered.first_key_value() else {
        return Err(rejected("publication requires at least one mode"));
    };
    if proposed.manifest.len() > super::MAX_WIRE || proposed.lock.len() > super::MAX_WIRE {
        return Err(rejected(
            "proposed definition exceeds the native input limit",
        ));
    }
    let definition = fsops::canonical(definition).map_err(|error| io_error(definition, error))?;
    let workspace = fsops::canonical(workspace).map_err(|error| io_error(workspace, error))?;
    let first_builder = Builder::open_launch(&definition, first)?;
    let lock = super::read_lock(pm, Some(proposed.lock))?;
    super::check_pins(pm, &lock.packages)?;
    let manifest = super::decode_manifest(pm, proposed.manifest, &definition)?;
    for mode in ordered.values() {
        super::staging_profile(&workspace, Some(&manifest), &lock, mode, true, true)?;
    }
    super::check_unverified(&definition, &lock, false)?;
    let mut client = crate::cli::definition::github::Client::new(&first_builder.home);
    sync::restore_packages(pm, &first_builder.home, &lock.packages, false, &mut client)?;
    let others = ordered
        .keys()
        .skip(1)
        .map(|name| first_builder.for_mode(name))
        .collect::<Result<Vec<_>, _>>()?;
    let mut publication = PreparedPublication {
        definition: vec![
            PublicationFile::capture(
                definition.join("agentpack.toml"),
                proposed.manifest.to_vec(),
                0o644,
            )?,
            PublicationFile::capture(definition.join("pack.lock"), proposed.lock.to_vec(), 0o644)?,
        ],
        definition_root: definition.clone(),
        workspace: workspace.clone(),
        future: None,
        modes: Vec::new(),
    };
    let mut candidates = ordered
        .into_values()
        .zip(std::iter::once(first_builder).chain(others))
        .map(|(mode, builder)| {
            let reservation = builder.reserve()?;
            Ok(PreparedMode {
                mode: mode.clone(),
                root: reservation.root.clone(),
                inventory: Vec::new(),
                digest: String::new(),
                builder,
                reservation: Some(reservation),
                harnesses: None,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    publication.future = FutureAuthored::prepare(pm, &workspace, &candidates[0].root, authored)?;
    let authored_workspace = publication
        .future
        .as_ref()
        .map_or(workspace.as_path(), FutureAuthored::workspace);
    let stage_modes = |pm: &mut Handle, candidates: &mut [PreparedMode]| {
        for candidate in candidates {
            let stage = ModeStage {
                definition: &definition,
                workspace: &workspace,
                mode: &candidate.mode,
                state: &candidate.builder.state,
                root: &candidate.root,
                agentpack: &candidate.builder.home,
            };
            candidate.harnesses = Some(sync::stage_mode(
                pm,
                &stage,
                authored_workspace,
                Some(proposed.manifest),
                proposed.lock,
                &BTreeSet::new(),
            )?);
            candidate.inventory = super::required_document(&candidate.root.join(".staged.json"))?;
            candidate.digest = format!(
                "sha256:{}",
                provenance::hex(&Sha256::digest(&candidate.inventory))
            );
        }
        Ok::<_, Error>(())
    };
    if candidates.len() == 1 {
        stage_modes(pm, &mut candidates)?;
    } else {
        // All workers can read the authored snapshot inside the first reservation.
        let batch_size = candidates.len().div_ceil(3);
        let mut batches = candidates.chunks_mut(batch_size);
        let first = batches.next().unwrap();
        let stage_modes = &stage_modes;
        std::thread::scope(|scope| {
            let workers = batches
                .map(|batch| {
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || stage_modes(&mut staging_pm()?, batch))
                        .map_err(|error| io_error(&definition, error))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut result = stage_modes(pm, first);
            for worker in workers {
                let staged = worker.join().map_err(|_| rejected("staging mode preparation failed"))?;
                result = result.and(staged);
            }
            result
        })?;
    }
    publication.modes = candidates;
    for file in &publication.definition {
        file.ensure_unchanged()?;
    }
    Ok(publication)
}

const DEFINITION_JOURNAL: &str = "staging-definition.publish";

#[derive(serde::Deserialize, serde::Serialize)]
struct DefinitionJournal {
    modes: Vec<String>,
    files: Vec<PublicationFile>,
}

// The builder holds the definition lock before it opens any mode locks.
pub(super) fn recover_definition(definition: &Path, state: &Path) -> Result<(), Error> {
    let path = state.join(DEFINITION_JOURNAL);
    let Some(bytes) = document(&path)? else { return Ok(()); };
    let journal: DefinitionJournal = serde_json::from_slice(&bytes)
        .map_err(|_| rejected("invalid definition publication journal"))?;
    let definition = fsops::canonical(definition).map_err(|error| io_error(definition, error))?;
    recover(&definition, &journal.modes, &journal.files, |_| Ok(()))?;
    publication::write_document(&path, None, 0o600)
}

impl PreparedPublication {
    pub fn commit_definition(mut self, check: impl FnOnce(&[PublicationFile]) -> Result<(), String>) -> Result<(), String> {
        let modes = self.modes.iter().map(|candidate| candidate.mode.clone()).collect();
        let path = self.modes[0].builder.state.join(DEFINITION_JOURNAL);
        let persisted = std::cell::Cell::new(false);
        self.commit_locked(
            |files| {
                check(files)?;
                let journal = DefinitionJournal { modes, files: files.to_vec() };
                let bytes = serde_json::to_vec(&journal).map_err(|error| error.to_string())?;
                if bytes.len() > super::MAX_WIRE { return Err("definition publication journal exceeds the input limit".into()); }
                persisted.set(true);
                publication::write_document(&path, Some(&bytes), 0o600).map_err(launch_error)
            },
            |complete| {
                if persisted.get() && complete {
                    publication::write_document(&path, None, 0o600).map_err(launch_error)?;
                }
                Ok(())
            },
        ).map_err(launch_error)?;
        publication::write_document(&path, None, 0o600).map_err(launch_error)
    }

    pub fn modes(&self) -> &[PreparedMode] {
        &self.modes
    }

    /// Apply checkout changes before making any candidate visible. The apply hook receives
    /// the before and after bytes for its durable undo journal. Both hooks run under the
    /// definition and mode locks. Rollback receives whether the host restored all its
    /// writes. The caller owns recovery of its journal after a process exit.
    pub fn commit(
        mut self,
        apply_checkout: impl FnOnce(&[PublicationFile]) -> Result<(), String>,
        rollback_checkout: impl FnOnce(bool) -> Result<(), String>,
    ) -> Result<(), String> {
        let result = self.commit_locked(apply_checkout, rollback_checkout);
        if result.is_err() {
            crate::state::obs::command_failure(&["stage-publication".into()]);
        }
        result.map_err(launch_error)
    }

    fn sync_candidates(&self) -> Result<(), Error> {
        let roots = self.modes.iter().flat_map(|mode| {
            [
                mode.root.as_path(),
                mode.harnesses.as_ref().unwrap().codex.root(),
            ]
        });
        publication::sync_trees(roots.clone())?;
        let parents = roots.map(|path| path.parent().unwrap()).collect::<BTreeSet<_>>();
        for parent in parents {
            publication::sync_directory(parent)?;
        }
        Ok(())
    }

    fn commit_locked(
        &mut self,
        apply_checkout: impl FnOnce(&[PublicationFile]) -> Result<(), String>,
        rollback_checkout: impl FnOnce(bool) -> Result<(), String>,
    ) -> Result<(), Error> {
        let mut guards = Vec::with_capacity(self.modes.len() * 2);
        let mut pointers = Vec::with_capacity(self.modes.len() * 3);
        let mut pm = staging_pm()?;
        let actual_agents = self.definition_root.join(".agents");
        let candidate_agents = match &self.future {
            Some(future) if self.definition_root == self.workspace => {
                future.workspace().join(".agents")
            }
            _ => actual_agents.clone(),
        };
        for candidate in &self.modes {
            let home = &candidate.harnesses.as_ref().unwrap().codex;
            guards.push(candidate.builder.publication_guard()?);
            guards.push(home.publication_guard()?);
            for (path, data) in home.publication_files(&candidate.root) {
                pointers.push(PublicationFile::capture(path, data, 0o600)?);
            }
            let name = candidate.root.file_name().unwrap().to_str().unwrap();
            pointers.push(PublicationFile::capture(
                candidate.builder.pointer(),
                format!("{name}\n").into_bytes(),
                0o600,
            )?);
        }
        // Flush the candidate trees while verifying inputs and preparing private pointer files.
        let pending = std::thread::scope(|scope| {
            let flush = std::thread::Builder::new()
                .spawn_scoped(scope, || self.sync_candidates())
                .map_err(|error| io_error(&self.definition_root, error))?;
            let verified = (|| {
                for candidate in &self.modes {
                    candidate.verify(&mut pm, &candidate_agents)?;
                }
                if let Some(future) = &self.future {
                    future.verify_before(&mut pm, &self.workspace)?;
                }
                Ok(())
            })();
            let pending = verified.and_then(|()| {
                pointers.iter().map(|file| {
                    if file.before.as_deref() == Some(&file.after) {
                        Ok(None)
                    } else {
                        publication::prepare_pointer(&file.path, &file.after, file.mode).map(Some)
                    }
                }).collect::<Result<Vec<_>, _>>()
            });
            let flushed = flush.join().map_err(|_| rejected("generation flush failed"))?;
            pending.and_then(|pending| flushed.map(|()| pending))
        })?;
        let pending = self.definition.iter().map(|_| None).chain(pending);
        let pending = pending.collect::<Vec<_>>();
        self.definition.extend(pointers);
        let files = &self.definition;
        for file in files {
            file.ensure_unchanged()?;
        }
        let mut attempted = Vec::new();
        let result = (|| {
            apply_checkout(files)?;
            if let Some(future) = self.future.take() {
                future.verify_after(&mut pm, &self.workspace)?;
            }
            for candidate in &self.modes {
                candidate.verify(&mut pm, &actual_agents)?;
            }
            for (file, pending) in files.iter().zip(pending) {
                file.ensure_unchanged()?;
                if file.before.as_deref() != Some(&file.after) {
                    attempted.push(file);
                    if let Some(pending) = pending {
                        publication::install_pointer(&file.path, pending)?;
                    } else {
                        publication::write_pending_document(&file.path, &file.after, file.mode)?;
                    }
                }
            }
            let parents = attempted
                .iter()
                .map(|file| file.path.parent().unwrap())
                .collect::<BTreeSet<_>>();
            for parent in parents {
                publication::sync_directory(parent)?;
            }
            Ok(())
        })();
        if let Err(cause) = result {
            let mut rollback_errors = Vec::new();
            for file in attempted.into_iter().rev() {
                if let Err(error) =
                    publication::write_document(&file.path, file.before.as_deref(), file.mode)
                {
                    rollback_errors.push(launch_error(error));
                }
            }
            if let Err(error) = rollback_checkout(rollback_errors.is_empty()) {
                rollback_errors.push(error);
            }
            if rollback_errors.is_empty() {
                return Err(cause);
            }
            for candidate in &mut self.modes {
                candidate.retain();
            }
            return Err(rejected(format!(
                "{}; publication rollback incomplete: {}",
                launch_error(cause),
                rollback_errors.join("; ")
            )));
        }
        for candidate in &mut self.modes {
            candidate.retain();
        }
        Ok(())
    }
}

pub(crate) mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        s.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

pub(crate) mod opt_base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                s.serialize_str(&encoded)
            }
            None => s.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        let opt = Option::<String>::deserialize(d)?;
        match opt {
            None => Ok(None),
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}
