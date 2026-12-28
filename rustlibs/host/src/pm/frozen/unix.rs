use crate::cli::definition::{lock::Package, mode::{ModeDefinition, Selection, Selector}};
use crate::launch::registry::{by_target, HARNESSES};
use crate::launch::managed::TARGET as MANAGED;
mod authored;
mod claude;
mod fsops;
mod generation;
#[cfg(unix)]
mod leftovers;
mod hooks;
pub use generation::lease_published;
#[cfg(target_os = "linux")]
pub use generation::lock_publication_reader;
#[cfg(target_os = "linux")]
pub(crate) use generation::lock_preflight_publication;
pub(super) mod launch;
mod launch_state;
mod lsp;
mod mcp;
mod mcp_stage;
pub(crate) mod plugin;
pub(super) mod preflight;
pub mod provenance;
mod publication;
pub(crate) mod transaction;
pub(super) mod records;
pub(super) mod sync;
pub(super) mod worker;

use super::super::{digest, valid_digest, verify};
use crate::libraries::{self, Handle};
use ap_abi::{
    ERR_OK, ERR_UNSUPPORTED, OP_PM_CACHE_VERIFY, OP_PM_DECODE_PROJECT_LOCK,
    OP_PM_DECODE_PROJECT_MANIFEST, OP_PM_DIGEST, OP_PM_LOCK_PINS, OP_PM_PREPARE_PROJECT_TREE,
    OP_PM_STAGE_FILES, OP_PM_STAGE_OVERLAY,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    time::{Duration, Instant},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MAX_WIRE: usize = 16 * 1024 * 1024;
const PLUGIN_ROOT_VARS: [&str; 3] = ["${CLAUDE_PLUGIN_ROOT}", "${CURSOR_PLUGIN_ROOT}", "${PLUGIN_ROOT}"];
const PLUGIN_DATA_VARS: [&str; 2] = ["${CLAUDE_PLUGIN_DATA}", "${PLUGIN_DATA}"];
const PREPARE_MISMATCH: i32 = 3;
const PREPARE_NEEDS_MANIFEST: i32 = 5;

#[derive(Debug)]
pub(crate) enum Error {
    Unsupported(String),
    Refused(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unsupported(reason) | Self::Refused(reason)) = self;
        formatter.write_str(reason)
    }
}

impl From<String> for Error {
    fn from(reason: String) -> Self {
        Self::Refused(reason)
    }
}

fn unsupported(reason: impl Into<String>) -> Error {
    Error::Unsupported(reason.into())
}
fn rejected(reason: impl Into<String>) -> Error {
    Error::Refused(reason.into())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Lock {
    #[serde(default)]
    packages: Vec<Package>,
    #[serde(default)]
    config: Config,
    #[serde(default)]
    legacy_content_hashes: usize,
    #[serde(default)]
    mcp_servers: Vec<serde_json::Value>,
    /// Modules of the global packages appended to `packages`, highest precedence first.
    #[serde(skip)]
    global_modules: Vec<String>,
    #[serde(skip)]
    global_servers: Vec<(String, serde_json::Value)>,
}

impl Lock {
    fn is_global(&self, module: &str) -> bool {
        self.global_modules.iter().any(|global| global == module)
    }
}

/// Puts the global packages and servers that apply to `workspace` below the lock's own.
/// The result is staged from and never written to pack.lock.
fn add_global(lock: &mut Lock, workspace: &Path) -> Result<(), Error> {
    let set = crate::launch::global::load(&global_home()?, workspace);
    push_global(lock, set);
    Ok(())
}

/// `add_global` for what is or was staged without downloading: an item not cached stays out.
fn add_cached_global(lock: &mut Lock, workspace: &Path) -> Result<(), Error> {
    use crate::launch::global::{cached, load, Set};
    let home = global_home()?;
    let mut items = load(&home, workspace).items;
    items.retain(|item| item.packages.iter().all(|package| cached(&home, &package.cache_key)));
    push_global(lock, Set::of(items));
    Ok(())
}

fn global_home() -> Result<PathBuf, Error> {
    libraries::agentpack_home().ok_or_else(|| rejected("cannot find the Agentpack home"))
}

fn push_global(lock: &mut Lock, set: crate::launch::global::Set) {
    for package in set.packages {
        if !lock.packages.iter().any(|own| own.module == package.module) {
            lock.global_modules.push(package.module.clone());
            lock.packages.push(package);
        }
    }
    lock.mcp_servers.extend(set.records);
    lock.global_servers = set.servers;
}

/// How long a launch waits for all the global packages it lacks.
const GLOBAL_DOWNLOAD_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// Leaves out, before anything is staged, each global item whose pins, download or cached content
/// cannot be used.
fn admit_global(pm: &mut Handle, home: &Path, workspace: &Path, repair: bool) {
    use crate::launch::global::{load, skip};
    let mut usable = Vec::new();
    for item in load(home, workspace).items {
        match check_pins(pm, &item.packages) {
            Ok(()) => usable.push(item),
            Err(error) => skip(home, &item, &error.to_string(), Vec::new()),
        }
    }
    download_global(home, &usable);
    for item in load(home, workspace).items {
        let verified = item
            .packages
            .iter()
            .try_for_each(|package| verify_global(pm, home, package, repair));
        if let Err(error) = verified {
            skip(home, &item, &error, Vec::new());
        }
    }
}

fn download_global(home: &Path, items: &[crate::launch::global::Selected]) {
    use crate::launch::global::{cached, skip};
    let lacking = |packages: &[Package]| -> Vec<Package> {
        let absent = packages.iter().filter(|package| !cached(home, &package.cache_key));
        absent.cloned().collect()
    };
    let wanted: Vec<_> = items
        .iter()
        .map(|item| (item, lacking(&item.packages)))
        .filter(|(_, packages)| !packages.is_empty())
        .collect();
    if wanted.is_empty() {
        return;
    }
    let work: Vec<_> = wanted.iter().map(|(_, packages)| packages.clone()).collect();
    let (send, received) = std::sync::mpsc::channel();
    let owned = home.to_owned();
    // A download that outlives the wait is left behind; the cache only ever gets whole entries.
    std::thread::spawn(move || {
        for (index, packages) in work.into_iter().enumerate() {
            // An empty directory is an entry that never arrived.
            for package in &packages {
                let _ = fs::remove_dir(owned.join("cache").join(&package.cache_key));
            }
            let fetched = libraries::load_pinned("pm")
                .and_then(|library| library.allocate())
                .map_err(|error| error.to_string())
                .and_then(|mut pm| {
                    let lock = crate::cli::definition::lock::Lock { packages, ..Default::default() };
                    crate::cli::definition::fetch_missing(&mut pm, &owned, &lock)
                });
            if send.send((index, fetched)).is_err() {
                return;
            }
        }
    });
    let deadline = Instant::now() + GLOBAL_DOWNLOAD_WAIT;
    let mut results: std::collections::BTreeMap<_, _> = std::iter::from_fn(|| {
        received.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
    })
    .take(wanted.len())
    .collect();
    for (index, (item, packages)) in wanted.iter().enumerate() {
        let missing: Vec<_> = lacking(packages).into_iter().map(|package| package.cache_key).collect();
        if missing.is_empty() {
            continue;
        }
        let reason = match results.remove(&index) {
            Some(Err(error)) => format!("its download failed: {error}"),
            Some(Ok(())) => "its package is not available".into(),
            None => "its download did not finish in time".into(),
        };
        skip(home, item, &reason, missing);
    }
}

fn verify_global(pm: &mut Handle, home: &Path, package: &Package, repair: bool) -> Result<(), String> {
    // Only an explicit `ap sync --repair` replaces content; a Library entry has no download.
    if repair && !package.module.starts_with("library/") {
        let mut client = crate::cli::definition::github::Client::new(home);
        sync::restore_packages(pm, home, std::slice::from_ref(package), true, &mut client)
            .map_err(|error| error.to_string())?;
    }
    let slot = home.join("cache").join(&package.cache_key);
    if !slot.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return Err(format!("cache entry {} is not a directory", slot.display()));
    }
    crate::cli::definition::package::verify(pm, home, package).map_err(|error| error.to_string())
}

/// Drops the global packages that fail a check, for readers that stage nothing.
fn usable_global(pm: &mut Handle, home: &Path, lock: &mut Lock) {
    let Lock { packages, global_modules, .. } = lock;
    packages.retain(|package| {
        !global_modules.contains(&package.module)
            || check_pins(pm, std::slice::from_ref(package)).is_ok()
                && verify_global(pm, home, package, false).is_ok()
    });
}

/// A global plugin's server never replaces one that is already there.
fn plugin_entries(
    servers: &mut std::collections::BTreeMap<String, crate::cli::definition::mcp::Entry>,
    root: &Path,
    module: &str,
    global: bool,
) {
    if !global {
        crate::cli::definition::mcp::plugin_entries(servers, root, module);
        return;
    }
    let mut own = Default::default();
    crate::cli::definition::mcp::plugin_entries(&mut own, root, module);
    for (name, entry) in own {
        servers.entry(name).or_insert(entry);
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    disabled_plugins: Vec<String>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    dependencies: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
    #[serde(default)]
    mcp: Option<serde_json::Value>,
    #[serde(default)]
    modes: std::collections::BTreeMap<String, ModeDefinition>,
}

fn plugin_data_path(project: &Path, module: &str) -> Result<PathBuf, Error> {
    let (_, state, _) = generation::locations(project)?;
    let directory: String = module.chars().map(|ch| {
        if ch.is_ascii_alphanumeric() { ch.to_ascii_lowercase() } else { '-' }
    }).collect();
    Ok(state.join("plugin-data").join(directory.trim_matches('-')))
}

fn plugin_data_dir(project: &Path, module: &str) -> Result<PathBuf, Error> {
    let data = plugin_data_path(project, module)?;
    fs::create_dir_all(&data).map_err(|error| io_error(&data, error))?;
    Ok(data)
}

struct Input<'a> {
    package: &'a Package,
    source: PathBuf,
    files: Vec<PathBuf>,
    stage: bool,
    restore: bool,
}

fn staging_pm() -> Result<Handle, Error> {
    let library = libraries::load_pinned("pm")?;
    for (op, purpose) in [
        (OP_PM_DIGEST, "tree digest"),
        (OP_PM_CACHE_VERIFY, "tree verification"),
        (OP_PM_STAGE_FILES, "package file listing"),
        (OP_PM_STAGE_OVERLAY, "package selection"),
        (OP_PM_LOCK_PINS, "lock pin check"),
        (OP_PM_PREPARE_PROJECT_TREE, "package preparation"),
        (OP_PM_DECODE_PROJECT_LOCK, "raw project lock decode"),
        (OP_PM_DECODE_PROJECT_MANIFEST, "raw project manifest decode"),
    ] {
        if library.info.caps & (1 << (op - 1)) == 0 {
            return Err(unsupported(format!("pinned PM lacks {purpose} (op {op})")));
        }
    }
    Ok(library.allocate()?)
}

pub(super) fn sync(project: &Path, output: super::Output<'_>) -> Result<serde_json::Value, Error> {
    sync_with_pm(project, project, "default", output, &mut staging_pm()?)
}

pub(crate) fn sync_with_pm(
    project: &Path,
    workspace: &Path,
    mode: &str,
    output: super::Output<'_>,
    pm: &mut Handle,
) -> Result<serde_json::Value, Error> {
    let project = fsops::canonical(project).map_err(|error| io_error(project, error))?;
    let lock_path = project.join("pack.lock");
    let manifest_path = project.join("agentpack.toml");
    let launching = matches!(
        output,
        super::Output::ClaudeLaunch(_, _) | super::Output::LaunchOverlay(_, _) | super::Output::CodexLaunch(_, _)
    );
    let builder = if matches!(output, super::Output::CheckGeneration) {
        Some(generation::Builder::open(&project)?)
    } else {
        None
    };
    let raw_lock = if launching {
        document(&lock_path)?
    } else {
        Some(required_document(&lock_path)?)
    };
    let raw_manifest = document(&manifest_path)?;
    render_packages(&project, workspace, workspace, mode, output, pm, builder.as_ref(), raw_manifest.as_deref(), raw_lock.as_deref(), None, None, &mut Default::default(), || {
        if document(&lock_path)? != raw_lock || document(&manifest_path)? != raw_manifest {
            return Err(rejected("project definition changed during frozen sync"));
        }
        Ok(())
    })
}

fn render_packages(
    project: &Path,
    workspace: &Path,
    // Where the launch happens; `workspace` may be a candidate copy of its authored files.
    launch_workspace: &Path,
    mode: &str,
    output: super::Output<'_>,
    pm: &mut Handle,
    builder: Option<&generation::Builder>,
    raw_manifest: Option<&[u8]>,
    raw_lock: Option<&[u8]>,
    mut plugin_mcp: Option<&mut std::collections::BTreeMap<String, crate::cli::definition::mcp::Entry>>,
    authored_inputs: Option<(&authored::Authored, &std::collections::BTreeSet<PathBuf>)>,
    harnesses: &mut crate::launch::staging::HarnessLibraries,
    validate: impl FnOnce() -> Result<(), Error>,
) -> Result<serde_json::Value, Error> {
    use super::Output;
    let destination = match output {
        Output::Overlay(path)
        | Output::ClaudeBundle(path)
        | Output::ClaudeLaunch(path, _)
        | Output::ModeOverlay(path, _, _)
        | Output::CodexLaunch(path, _)
        | Output::LaunchOverlay(path, _) => Some(path),
        Output::CheckGeneration => None,
    };
    let mut lock = read_lock(pm, raw_lock)?;
    let target = match output {
        Output::ClaudeLaunch(_, _) => Some("claude"),
        Output::CodexLaunch(_, _) => Some("codex"),
        Output::LaunchOverlay(_, target) => Some(target),
        _ => None,
    };
    let publish_mode = matches!(output, Output::ModeOverlay(..));
    let supports_mcp = target.is_some() || publish_mode;
    if supports_mcp {
        add_cached_global(&mut lock, launch_workspace)?;
    }
    check_pins(pm, &lock.packages)?;
    let manifest = raw_manifest
        .map(|bytes| decode_manifest(pm, bytes, project))
        .transpose()?;
    let effective = staging_profile(
        workspace,
        manifest.as_ref(),
        &lock,
        mode,
        supports_mcp,
        supports_mcp,
    )?;
    let selections = overlay(pm, &lock)?;
    let home = libraries::agentpack_home()
        .ok_or_else(|| rejected("cannot find the Agentpack home"))?;
    let cache = home.join("cache");
    validate_selectors(&effective, workspace, &cache, manifest.as_ref(), &lock)?;
    let inputs = plan_inputs(pm, &home, &lock.packages, &selections, &effective, publish_mode)?;
    let parent = match (destination, builder) {
        (Some(path), _) => path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
        (None, Some(builder)) => &builder.modes,
        (None, None) => unreachable!("generation builder required"),
    };
    let parent = fs::canonicalize(parent).map_err(|error| io_error(parent, error))?;
    if fs::canonicalize(&cache).is_ok_and(|cache| parent.starts_with(cache))
        || inputs.iter().any(|entry| parent.starts_with(&entry.source))
        || builder.is_some() && parent.starts_with(project)
    {
        return Err(rejected(
            "output directory lies within a package input or the cache",
        ));
    }

    let reservation = builder.map(generation::Builder::reserve).transpose()?;
    let result = (|| {
        let destination = if let Some(reservation) = &reservation {
            let plugins = reservation.root.join("plugins");
            fs::create_dir(&plugins).map_err(|error| io_error(&plugins, error))?;
            plugins.join("agentpack-bundle")
        } else {
            parent.join(
                destination
                    .and_then(Path::file_name)
                    .ok_or_else(|| rejected("output directory must have a name"))?,
            )
        };
        if exists(&destination)? {
            return Err(rejected("output directory already exists"));
        }
        let scratch = tempfile::Builder::new()
            .prefix(".ap-frozen-")
            .tempdir_in(
                reservation
                    .as_ref()
                    .map_or(parent.as_path(), |reservation| reservation.root.as_path()),
            )
            .map_err(|error| io_error(&destination, error))?;
        let stage = scratch.path().join("stage");
        fs::create_dir(&stage).map_err(|error| io_error(&stage, error))?;
        let mut staged = 0;
        let mut staged_plugins = 0;
        let mut restored = 0;
        let mut language_servers = lsp::LanguageServers::default();
        let lsp_roots = scratch.path().join("lsp-roots");
        let mut guidance = plugin::rules::Guidance::default();
        use crate::launch::staging::{MODE_ARTIFACTS, MODE_HOOKS};
        let mut hooks = Vec::new();
        match output {
            Output::ModeOverlay(_, root, codex) => {
                for harness in HARNESSES.iter().filter(|harness| harness.renders_hooks()) {
                    let target = harness.target();
                    let published = if target == "codex" { codex.to_owned() } else { root.join(harness.bundle) };
                    hooks.push((hooks::Hooks::new(target), stage.join(MODE_HOOKS).join(target), published));
                }
            }
            Output::CodexLaunch(_, root) => hooks.push((hooks::Hooks::new("codex"), stage.clone(), root.to_owned())),
            Output::LaunchOverlay(_, MANAGED) => hooks.push((hooks::Hooks::new(MANAGED), stage.clone(), destination.clone())),
            _ => if let Some(harness) = target.and_then(by_target).filter(|harness| harness.renders_hooks()) {
                hooks.push((hooks::Hooks::new(harness.target()), stage.clone(), destination.clone()));
            },
        }
        let mut servers = std::collections::BTreeMap::new();
        let mut inputs = inputs;
        // The project's packages first, so theirs win a skill or command name.
        inputs.sort_by_key(|entry| {
            let global = lock.global_modules.iter().position(|module| *module == entry.package.module);
            (global.map_or(0, |index| index + 1), &entry.package.cache_key)
        });
        for entry in inputs {
            if !entry.stage && !entry.restore {
                continue;
            }
            let snapshot = tempfile::tempdir_in(scratch.path())
                .map_err(|error| io_error(scratch.path(), error))?;
            prepare_snapshot(pm, &entry, snapshot.path())?;
            if entry.restore {
                restored += 1;
            }
            if entry.stage {
                let module = &entry.package.module;
                let global = lock.is_global(module);
                let sources = (!hooks.is_empty())
                    .then(|| hooks::package_sources(snapshot.path(), module, &effective))
                    .transpose()?;
                select_package_files(pm, snapshot.path(), entry.package, &effective, true)?;
                let default_hooks = sources.is_some() || target == Some("grok") || matches!(output, Output::ModeOverlay(..));
                if let Some(sources) = sources {
                    let origin = hooks::Origin { module: &entry.package.module, key: &entry.package.cache_key, layer: if entry.package.kind == "skill" { 2 } else { 1 }, root: &entry.source };
                    for (hooks, path, published) in &mut hooks {
                        hooks.collect(pm, snapshot.path(), path, published, &origin, &sources, &effective)?;
                    }
                }
                if entry.package.kind == "plugin" {
                    if supports_mcp && target != Some(MANAGED) {
                        language_servers.collect(pm, snapshot.path(), &lsp_roots, entry.package, &effective)?;
                    }
                    let layout = match output {
                        Output::ModeOverlay(..) => {
                            if let Some(servers) = plugin_mcp.as_deref_mut().filter(|_| effective.package(&entry.package.module, "mcp.json")) {
                                plugin_entries(servers, snapshot.path(), &entry.package.module, global);
                            }
                            plugin::Layout::Mode
                        }
                        Output::LaunchOverlay(_, target) => plugin::Layout::Target(target),
                        Output::CodexLaunch(_, _) => plugin::Layout::Target("codex"),
                        _ => plugin::Layout::Target("claude"),
                    };
                    if target.is_some() && effective.package(&entry.package.module, "mcp.json") {
                        plugin_entries(&mut servers, snapshot.path(), &entry.package.module, global);
                    }
                    staged += plugin::stage(pm, snapshot.path(), &stage, &entry.package.module, layout, supports_mcp, default_hooks, global, &mut guidance, harnesses)?;
                    staged_plugins += 1;
                } else {
                    plugin::files::stage_overlay(pm, snapshot.path(), module, false)?;
                    if exists(&snapshot.path().join("SKILL.md"))? {
                        let target = match output {
                            Output::ModeOverlay(..) => None,
                            Output::LaunchOverlay(_, target) => Some(target),
                            _ => target.or(Some("claude")),
                        };
                        stage_skill(snapshot.path(), &stage, entry.package, target, global)?;
                        staged += 1;
                    } else {
                        stage_member(snapshot.path(), &stage.join("skills").join(skill_folder(entry.package)?), global)?;
                    }
                }
            }
        }
        if !hooks.is_empty() {
            if let Some((authored, source)) = hooks::authored_snapshot(workspace, scratch.path(), &effective)? {
                let root = workspace.join(".agents");
                let origin = hooks::Origin { module: "dot-agents", key: "dot-agents-dot-agents", layer: 3, root: &root };
                for (hooks, path, published) in &mut hooks {
                    hooks.collect(pm, authored.path(), path, published, &origin, std::slice::from_ref(&source), &effective)?;
                }
            }
        }
        let launch_root = target.map(|target| match target {
            "claude" | "agy" | "grok" | "cursor" => destination.parent().and_then(Path::parent).unwrap(),
            _ => destination.parent().unwrap(),
        });
        match output {
            Output::ModeOverlay(_, root, _) => {
                let targets = HARNESSES.each_ref().map(|harness| {
                    let target = harness.target();
                    (target, stage.join(crate::launch::staging::MODE_ARTIFACTS).join(target))
                });
                language_servers.write(&lsp_roots, project, root, &targets)?;
            }
            _ => if let (Some(target), Some(root)) = (target, launch_root) {
                language_servers.write(&lsp_roots, project, root, &[(target, stage.clone())])?;
            },
        }
        let codex_hooks = if target == Some("codex") {
            let authored = authored::Authored::read(pm, workspace)?;
            let ejected = &Default::default();
            if let Some(config) = authored.codex_input("config.toml", &effective, ejected)? {
                crate::launch::files::write_private(&stage.join("config.toml"), &config)?;
            }
            let hooks = authored.codex_input("hooks.json", &effective, ejected)?;
            authored.validate(pm, workspace)?;
            hooks
        } else {
            None
        };
        if let Some(root) = launch_root {
            let authored = authored::mcp(workspace)?;
            let mut servers = mcp_stage::finish(servers, authored.as_ref(), manifest.as_ref(), &effective, &lock);
            let mut trees = mcp::Trees::new(root);
            for (name, entry) in &mut servers {
                if let Some(server) = mcp::pin(name, &entry.server, &lock.mcp_servers, Some(&mut trees))? {
                    entry.server = server;
                }
            }
            mcp_stage::resolve_plugin_paths(pm, &mut servers, &lock, &effective, project, root)?;
            trees.write((target == Some("claude")).then_some(stage.as_path()))?;
            let (home, state, _) = generation::locations(project)?;
            mcp_stage::write_native_config(&stage, &home, &state, servers, manifest.as_ref().and_then(|manifest| manifest.mcp.as_ref()), target == Some(MANAGED))?;
        }
        validate()?;
        for (hooks, path, _) in hooks {
            hooks.write(&path)?;
        }
        if let Some(seed) = codex_hooks {
            let path = stage.join("hooks.json");
            crate::launch::codex::merge_seeded_hooks(harnesses.load("codex")?, &path, &seed, path.is_file())?;
        }
        if matches!(target, Some("claude" | "codex" | "opencode" | "grok" | "omp" | MANAGED)) || matches!(output, Output::ModeOverlay(..)) {
            let initial;
            let empty = std::collections::BTreeSet::new();
            let (authored, ejected) = match authored_inputs {
                Some(inputs) => inputs,
                None => {
                    initial = authored::Authored::read(pm, workspace)?;
                    (&initial, &empty)
                }
            };
            let authored_enabled = target != Some(MANAGED) || std::env::var_os("AGENTPACK_DOT_AGENTS").as_deref() != Some("0".as_ref());
            if authored_enabled {
                authored.add_guidance(&mut guidance, &effective, ejected)?;
            }
            let authored_agents = authored.agents_md().filter(|_| authored_enabled).filter(|_| {
                effective.authored("AGENTS.md") && !ejected.contains(&workspace.join(".agents/AGENTS.md"))
            });
            match output {
                Output::ClaudeLaunch(..) => guidance.write_claude(&stage, &destination, harnesses)?,
                Output::ModeOverlay(_, root, _) => {
                    guidance.write_claude(&stage.join(MODE_HOOKS).join("claude"), &root.join("plugins/agentpack-bundle"), harnesses)?;
                    for target in ["codex", "opencode"] {
                        let source = if target == "codex" { authored_agents } else { None };
                        guidance.write_markdown(&stage.join(MODE_ARTIFACTS).join(target), source)?;
                    }
                    for target in ["grok", "omp"] {
                        guidance.write_input(&stage.join(MODE_ARTIFACTS).join(target))?;
                    }
                }
                Output::CodexLaunch(..) => guidance.write_markdown(&stage, authored_agents)?,
                Output::LaunchOverlay(_, "opencode") => guidance.write_markdown(&stage, None)?,
                Output::LaunchOverlay(_, "grok" | "omp") => guidance.write_input(&stage)?,
                Output::LaunchOverlay(_, MANAGED) => {
                    let workspace_agents = document(&workspace.join("AGENTS.md"))?;
                    guidance.write_managed(&stage, workspace_agents.as_deref(), authored_agents)?;
                }
                _ => (),
            }
            authored.validate(pm, workspace)?;
        }
        if publish_mode {
            // Mode staging inventories the finished harness trees, which consume this overlay.
            fsops::rename_noreplace(&stage, &destination)
                .map_err(|error| io_error(&destination, error.into()))?;
            return Ok(serde_json::Value::Null);
        }
        let stage_digest = digest(pm, stage.as_os_str().as_encoded_bytes())?;
        let bundle_digest = if matches!(output, Output::Overlay(_) | Output::LaunchOverlay(_, _) | Output::CodexLaunch(_, _)) {
            None
        } else {
            let companions = match output {
                Output::ClaudeLaunch(_, bytes) => Some(bytes),
                _ => None,
            };
            claude::write_companions(&stage, companions)?;
            Some(digest(pm, stage.as_os_str().as_encoded_bytes())?)
        };
        fsops::rename_noreplace(&stage, &destination)
            .map_err(|error| io_error(&destination, error.into()))?;
        let lock_hex: String = Sha256::digest(raw_lock.unwrap_or_default())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mut receipt = serde_json::json!({
            "lockDigest": format!("sha256:{lock_hex}"),
            "stageDigest": stage_digest,
            "stagedSkills": staged,
            "stagedPlugins": staged_plugins,
            "localRestores": restored,
        });
        if let Some(bundle_digest) = bundle_digest {
            receipt["bundleDigest"] = serde_json::json!(bundle_digest);
        }
        if let Some(reservation) = &reservation {
            crate::pm::inventory::write_and_verify(
                &reservation.root,
                fsops::owner(),
            )
            .map_err(|(code, error)| {
                if code == 2 {
                    unsupported(error)
                } else {
                    rejected(error)
                }
            })?;
            receipt["checkedGeneration"] =
                serde_json::json!(reservation.root.file_name().unwrap().to_str().unwrap());
        }
        Ok(receipt)
    })();
    if let Some(reservation) = reservation {
        reservation.discard()?;
    }
    result
}

fn read_lock(pm: &mut Handle, input: Option<&[u8]>) -> Result<Lock, Error> {
    match input {
        Some(input) => decode(pm, OP_PM_DECODE_PROJECT_LOCK, &[input], "pack.lock"),
        None => Ok(Lock::default()),
    }
}

fn read_artifact_file(file: &mut File, path: &Path) -> Result<Vec<u8>, Error> {
    let meta = file.metadata().map_err(|error| io_error(path, error))?;
    if !meta.is_file() || meta.len() > MAX_WIRE as u64 {
        return Err(unsupported(
            "artifact source must be a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_WIRE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(path, error))?;
    if bytes.len() > MAX_WIRE {
        return Err(unsupported(
            "artifact source must be a bounded regular file",
        ));
    }
    Ok(bytes)
}

fn required_document(path: &Path) -> Result<Vec<u8>, Error> {
    document(path)?.ok_or_else(|| rejected(format!("missing {}", path.display())))
}

fn document(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let file = match fsops::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(path, error.into())),
    };
    if !file
        .metadata()
        .map_err(|error| io_error(path, error))?
        .is_file()
    {
        return Err(unsupported(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut data = Vec::new();
    file.take((MAX_WIRE + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|error| io_error(path, error))?;
    if data.len() > MAX_WIRE {
        return Err(unsupported(format!(
            "{} exceeds the native input limit",
            path.display()
        )));
    }
    Ok(Some(data))
}

fn decode<T: serde::de::DeserializeOwned>(
    pm: &mut Handle,
    op: u32,
    parts: &[&[u8]],
    label: &str,
) -> Result<T, Error> {
    let (status, [data]) = pm.invoke(op, parts, MAX_WIRE)?;
    match status {
        ERR_OK => serde_json::from_slice(&data)
            .map_err(|_| rejected(format!("native PM returned an invalid {label} record"))),
        ERR_UNSUPPORTED => Err(unsupported(format!(
            "{label} requires the full TOML decoder"
        ))),
        _ => {
            let kind = serde_json::from_slice::<serde_json::Value>(&data)
                .ok()
                .and_then(|value| match value["error"].as_str() {
                    Some("malformedHash") => Some("invalid content_hash"),
                    Some("invalidKind") => Some("invalid package kind"),
                    Some("invalidModeBase") => Some("invalid mode base"),
                    Some("versionConflict" | "unsupportedVersion") => {
                        Some("invalid lockfile_version")
                    }
                    _ => None,
                })
                .unwrap_or("invalid input");
            Err(rejected(format!("{label}: {kind}")))
        }
    }
}

fn decode_manifest(pm: &mut Handle, data: &[u8], root: &Path) -> Result<Manifest, Error> {
    let basename = root
        .file_name()
        .unwrap_or(root.as_os_str())
        .to_str()
        .ok_or_else(|| unsupported("project directory name requires UTF-8"))?;
    let text = std::str::from_utf8(data).map_err(|_| rejected("agentpack.toml requires UTF-8"))?;
    let manifest = crate::cli::definition::decode_manifest(pm, text, basename).map_err(rejected)?;
    serde_json::from_value(manifest).map_err(|error| rejected(format!("agentpack.toml: {error}")))
}

fn nul_field(wire: &mut Vec<u8>, field: &str) -> Result<(), Error> {
    if field.as_bytes().contains(&0) {
        return Err(unsupported("pin fields containing NUL"));
    }
    wire.extend_from_slice(field.as_bytes());
    wire.push(0);
    Ok(())
}

fn check_pins(pm: &mut Handle, packages: &[Package]) -> Result<(), Error> {
    let mut wire = vec![0];
    for entry in packages {
        wire.push(if entry.content_hash.is_empty() {
            b'0'
        } else {
            b'1'
        });
        for field in [
            &entry.module,
            &entry.kind,
            &entry.url,
            &entry.owner,
            &entry.repo,
            &entry.path,
            &entry.commit,
            &entry.cache_key,
            &entry.content_hash,
        ] {
            nul_field(&mut wire, field)?;
        }
    }
    let (status, [result]) = pm.invoke(OP_PM_LOCK_PINS, &[&wire], 73)?;
    if status == ERR_UNSUPPORTED {
        return Err(unsupported("pin identity requires host canonicalization"));
    }
    if status != ERR_OK || result.len() < 9 {
        return Err(rejected("invalid native pin check result"));
    }
    if result == [0; 9] {
        return Ok(());
    }
    let index = usize::try_from(u64::from_le_bytes(result[1..9].try_into().unwrap())).ok();
    let Some(entry) = index.and_then(|index| packages.get(index)) else {
        return Err(rejected("invalid native pin check index"));
    };
    match (result[0], result.len()) {
        (1, 9) => Err(rejected(format!(
            "missing GitHub pins for {}",
            entry.module
        ))),
        (2, 73) => {
            let expected = std::str::from_utf8(&result[9..])
                .map_err(|_| rejected("invalid expected cache key"))?;
            Err(rejected(format!(
                "pack.lock entry for {} has cache_key {}, expected {expected}",
                entry.module, entry.cache_key
            )))
        }
        _ => Err(rejected("invalid native pin decision")),
    }
}

const REQUIRE_VERIFIED: &str = "AGENTPACK_REQUIRE_VERIFIED";

fn check_unverified(project: &Path, lock: &Lock, warn: bool) -> Result<(), Error> {
    let unverified = || lock.packages.iter().filter(|entry| {
        !entry.cache_key.is_empty() && entry.content_hash.is_empty()
    });
    let count = unverified().count();
    if count == 0 {
        return Ok(());
    }
    if launch::enabled(REQUIRE_VERIFIED) {
        let modules = unverified().map(|entry| entry.module.as_str()).collect::<Vec<_>>().join(", ");
        return Err(rejected(format!(
            "{} has {count} package(s) without a content hash ({modules}) and {REQUIRE_VERIFIED} is set; run `agentpack lock` to record them",
            project.join("pack.lock").display(),
        )));
    }
    if warn {
        if lock.legacy_content_hashes != 0 {
            eprintln!("warning: pack.lock has v1 content hashes; run `agentpack lock` to record v2 ({count} package(s) are not verified)");
        } else {
            eprintln!("warning: {count} package(s) in pack.lock have no content hash and are not verified; run `agentpack lock` to record them");
        }
    }
    Ok(())
}

fn staging_profile(
    project: &Path,
    manifest: Option<&Manifest>,
    lock: &Lock,
    mode: &str,
    direct_mcp: bool,
    allow_legacy: bool,
) -> Result<Selection, Error> {
    check_dot_agents(project)?;
    if lock.mcp_servers.iter().any(|server| {
        !direct_mcp
            || !(matches!(server["status"].as_str(), Some("unpinnable" | "unpinned"))
                || server["status"] == "pinned"
                    && server["launcher"] == "npm")
    }) || !direct_mcp && (manifest.is_some_and(|manifest| manifest.mcp.is_some()) || project.join(".agents/mcp.json").exists())
    {
        return Err(unsupported("MCP staging"));
    }
    if !allow_legacy && lock.packages.iter().any(|entry| entry.content_hash.is_empty()) {
        return Err(unsupported("frozen staging requires content-hashed skill or plugin packages"));
    }
    if lock.packages.iter().any(|entry| {
        !matches!(entry.kind.as_str(), "skill" | "plugin") || !entry.content_hash.is_empty() && !valid_digest(&entry.content_hash)
    }) {
        return Err(unsupported("invalid frozen package kind or content hash"));
    }
    let definition = manifest.and_then(|manifest| manifest.modes.get(mode));
    if definition.is_none() && mode != "default" {
        return Err(rejected(format!("unknown mode: {mode}")));
    }
    Selection::new(definition).map_err(rejected)
}

fn validate_selectors(
    selection: &Selection,
    workspace: &Path,
    cache: &Path,
    manifest: Option<&Manifest>,
    lock: &Lock,
) -> Result<(), Error> {
    let exists = |path: &Path| path.symlink_metadata().is_ok_and(|info| !info.is_dir());
    for selector in selection.selectors() {
        match selector {
            Selector::Package(module, path) => {
                let package = lock.packages.iter().find(|entry| entry.module == *module);
                if package.is_none() && !manifest.is_some_and(|manifest| manifest.dependencies.contains_key(module)) {
                    // A global package, which may not load here.
                    if crate::launch::global::names(&global_home()?).modules.contains(module) {
                        continue;
                    }
                    return Err(rejected(format!("mode: unknown package selector target: {module}")));
                }
                if let Some(path) = path {
                    if !package.is_some_and(|package| validate_cache_key(package).is_ok()
                        && exists(&cache.join(&package.cache_key).join(path))) {
                        return Err(rejected(format!("mode: unknown package path selector target: {module}:{path}")));
                    }
                }
            }
            Selector::Authored(path) if !exists(&workspace.join(".agents").join(path)) => {
                return Err(rejected(format!("mode: unknown .agents selector target: {path}")));
            }
            Selector::Mcp(name) => {
                let mut entries = std::collections::BTreeMap::new();
                for package in lock.packages.iter().filter(|package| package.kind == "plugin") {
                    validate_cache_key(package)?;
                    if !lock.config.disabled_plugins.iter().any(|key| key == &package.cache_key || key == &package.cache_key[..16]) {
                        crate::cli::definition::mcp::plugin_entries(&mut entries, &cache.join(&package.cache_key), &package.module);
                    }
                }
                if let Some(mcp) = manifest.and_then(|manifest| manifest.mcp.as_ref()) {
                    crate::cli::definition::mcp::manifest_entries(&mut entries, mcp);
                }
                if let Some(mcp) = authored::mcp(workspace)? {
                    crate::cli::definition::mcp::authored_entries(&mut entries, &mcp, |_, _| {});
                }
                if !entries.contains_key(name)
                    && !crate::launch::global::names(&global_home()?).servers.contains(name)
                {
                    return Err(rejected(format!("mode: unknown MCP selector target: {name}")));
                }
            }
            Selector::Authored(_) => {}
        }
    }
    Ok(())
}

fn check_dot_agents(project: &Path) -> Result<(), Error> {
    let agents = project.join(".agents");
    let plugins = agents.join("plugins");
    for (directory, allowed) in [(&agents, "plugins"), (&plugins, "agentpack-bundle")] {
        match directory.symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(directory, error)),
            _ => return Err(unsupported("workspace .agents inputs")),
        }
        for entry in fs::read_dir(directory).map_err(|error| io_error(directory, error))? {
            let entry = entry.map_err(|error| io_error(directory, error))?;
            let name = entry.file_name();
            if directory == &agents && name != allowed {
                let kind = entry.file_type().map_err(|error| io_error(&entry.path(), error))?;
                let accepted = if authored::component(&name)
                    || name.as_encoded_bytes().starts_with(b".agentpack-bundle-")
                {
                    kind.is_dir()
                } else if authored::DOCUMENTS.iter().any(|document| name == *document) {
                    kind.is_file()
                } else {
                    (kind.is_file() || kind.is_dir())
                        && agents.join("hooks/hooks.json").symlink_metadata().is_ok_and(|info| info.is_file())
                };
                if accepted {
                    continue;
                }
            }
            if name != allowed {
                return Err(unsupported("workspace .agents inputs"));
            }
        }
    }
    Ok(())
}

fn overlay(pm: &mut Handle, lock: &Lock) -> Result<Vec<u8>, Error> {
    let all: Vec<_> = lock.packages.iter().collect();
    let mut flags = overlay_of(pm, lock, &all)?;
    if !lock.global_modules.is_empty() {
        // A global package never shadows one of the project's own.
        let own: Vec<_> = all.iter().copied().filter(|package| !lock.is_global(&package.module)).collect();
        let mut own = overlay_of(pm, lock, &own)?.into_iter();
        for (package, flags) in all.iter().zip(&mut flags) {
            if !lock.is_global(&package.module) {
                *flags = own.next().unwrap();
            }
        }
    }
    Ok(flags)
}

fn overlay_of(pm: &mut Handle, lock: &Lock, selected: &[&Package]) -> Result<Vec<u8>, Error> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let mut packages = Vec::new();
    let mut disabled = Vec::new();
    for entry in selected {
        packages.push(if entry.kind == "plugin" { b'p' } else { b's' });
        for field in [
            &entry.cache_key,
            &entry.owner,
            &entry.repo,
            &entry.commit,
            &entry.path,
        ] {
            nul_field(&mut packages, field)?;
        }
    }
    for key in &lock.config.disabled_plugins {
        nul_field(&mut disabled, key)?;
    }
    let (status, [flags]) = pm.invoke(
        OP_PM_STAGE_OVERLAY,
        &[&packages, &disabled],
        selected.len(),
    )?;
    if status != ERR_OK
        || flags.len() != selected.len()
        || flags.iter().any(|flag| flag & !7 != 0)
    {
        return Err(rejected("invalid native package overlay decision"));
    }
    Ok(flags)
}

fn plan_inputs<'a>(
    pm: &mut Handle,
    home: &Path,
    packages: &'a [Package],
    selections: &[u8],
    mode: &Selection,
    report_integrity: bool,
) -> Result<Vec<Input<'a>>, Error> {
    let cache = home.join("cache");
    let mut entries = Vec::new();
    for (entry, flags) in packages.iter().zip(selections) {
        validate_cache_key(entry)?;
        let stage = mode.any_package(&entry.module) && *flags == 0;
        let cached = cache.join(&entry.cache_key);
        let (source, restore) = match fs::symlink_metadata(&cached) {
            Ok(info) if info.is_dir() => {
                if fs::read_dir(&cached)
                    .map_err(|error| io_error(&cached, error))?
                    .next()
                    .is_none()
                {
                    (local_source(entry)?, true)
                } else {
                    if report_integrity {
                        crate::cli::definition::package::verify(pm, home, entry)?;
                    } else if !entry.content_hash.is_empty() {
                        verify(pm, &cached, &entry.content_hash)?;
                    }
                    (cached, false)
                }
            }
            Ok(_) => {
                return Err(rejected(format!(
                    "cache entry {} is not a directory",
                    cached.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (local_source(entry)?, true),
            Err(error) => return Err(io_error(&cached, error)),
        };
        let files = if restore {
            let files = plugin::files::local_files(pm, &source)?;
            check_local_files(entry, &files)?;
            files
        } else if stage {
            plugin::files::list(pm, &source)?.paths
        } else {
            Vec::new()
        };
        let markers: &[&str] = if entry.kind == "plugin" {
            &plugin::MANIFESTS
        } else {
            &["SKILL.md"]
        };
        if (!restore || entry.kind == "skill")
            && !markers.iter().any(|marker| {
                if stage || restore {
                    files.iter().any(|file| file == Path::new(marker))
                } else {
                    fs::symlink_metadata(source.join(marker)).is_ok_and(|info| info.is_file())
                }
            })
        {
            return Err(unsupported(format!(
                "{} has no regular package marker",
                entry.module
            )));
        }
        entries.push(Input {
            package: entry,
            source,
            files,
            stage,
            restore,
        });
    }
    Ok(entries)
}

fn check_local_files(package: &Package, files: &[PathBuf]) -> Result<(), Error> {
    if files.iter().any(|path| {
        path.components().any(|part| matches!(part.as_os_str().to_str(), Some(".git" | ".gitignore")))
    }) {
        return Err(unsupported(format!("local Git ignore evaluation for {}", package.module)));
    }
    Ok(())
}

fn validate_cache_key(entry: &Package) -> Result<(), Error> {
    if entry.cache_key.len() != 64
        || !entry
            .cache_key
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(rejected(format!("invalid cache_key for {}", entry.module)));
    }
    Ok(())
}

fn skill_folder(entry: &Package) -> Result<String, Error> {
    let tail = entry.path.trim_end_matches('/').rsplit('/').next().unwrap();
    let name = if matches!(tail, "" | ".") {
        &entry.repo
    } else {
        tail
    };
    if name.is_empty()
        || matches!(name, "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(unsupported(format!(
            "skill folder name for {}",
            entry.module
        )));
    }
    Ok(name.to_owned())
}

fn local_source(entry: &Package) -> Result<PathBuf, Error> {
    let source = entry
        .url
        .strip_prefix("file://")
        .filter(|path| path.starts_with('/') && !path.contains(['?', '#', '\\']))
        .and_then(|path| {
            percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .ok()
        })
        .filter(|path| {
            !path.contains(['%', '\0']) && !path.split('/').any(|part| matches!(part, "." | ".."))
        })
        .map(|path| {
            let path = path.as_ref();
            #[cfg(windows)]
            let path = if path.as_bytes().get(2) == Some(&b':') { &path[1..] } else { path };
            PathBuf::from(path)
        })
        .ok_or_else(|| {
            unsupported(format!(
                "{} needs a restore outside the supported local file URL form",
                entry.module
            ))
        })?;
    let source = fs::canonicalize(&source).map_err(|error| io_error(&source, error))?;
    if !source.is_dir() {
        return Err(rejected(format!(
            "local source for {} is not a directory",
            entry.module
        )));
    }
    for ancestor in source.ancestors() {
        if exists(&ancestor.join(".git"))? {
            return Err(unsupported(format!(
                "local Git worktree restore for {}",
                entry.module
            )));
        }
    }
    Ok(source)
}

fn list_files(pm: &mut Handle, source: &Path) -> Result<Vec<PathBuf>, Error> {
    let (status, [data]) = pm.invoke(
        OP_PM_STAGE_FILES,
        &[source.as_os_str().as_encoded_bytes()],
        MAX_WIRE,
    )?;
    if status == ERR_UNSUPPORTED {
        return Err(unsupported(format!(
            "nonregular file or unsupported listing in {}",
            source.display()
        )));
    }
    if status != ERR_OK {
        return Err(rejected(format!("cannot list {}", source.display())));
    }
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let data = data
        .strip_suffix(b"\0")
        .ok_or_else(|| rejected("invalid PM file listing"))?;
    std::str::from_utf8(data)
        .map_err(|_| unsupported("non-UTF-8 package filename"))?
        .split('\0')
        .map(|value| {
            if value.contains('\\') || value.split('/').any(|part| matches!(part, "" | "." | ".."))
                || (cfg!(windows) && value.contains(':'))
            {
                Err(unsupported("unsafe package relative path"))
            } else {
                Ok(PathBuf::from(value))
            }
        })
        .collect()
}

fn prepare_snapshot(pm: &mut Handle, entry: &Input<'_>, output: &Path) -> Result<(), Error> {
    // Legacy pins still stage from a coherent private copy of the cache entry.
    let observed = if !entry.restore && entry.package.content_hash.is_empty() {
        Some(digest(pm, entry.source.as_os_str().as_encoded_bytes())?)
    } else {
        None
    };
    copy_package_files(&entry.source, &entry.files, output)?;
    if entry.restore {
        prepare_local(pm, output, entry.package)?;
    } else {
        verify(pm, output, observed.as_deref().unwrap_or(&entry.package.content_hash))?;
    }
    Ok(())
}

fn copy_package_files(source_root: &Path, files: &[PathBuf], output: &Path) -> Result<(), Error> {
    let root = open_package_root(source_root)?;
    for relative in files {
        let source = source_root.join(relative);
        let target = output.join(relative);
        let parent = target.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        let (directory, name) = package_parent(&root, relative).map_err(|error| io_error(&source, error))?;
        let directory = directory.as_ref().unwrap_or(&root);
        let mut input = match fsops::package_member(directory, name).map_err(|error| io_error(&source, error))? {
            fsops::PackageMember::File(file) => file,
            fsops::PackageMember::Link(link) => {
                let mut depth = relative.components().count() - 1;
                let inside = link.components().all(|component| match component {
                    Component::Normal(_) => { depth += 1; true }
                    Component::CurDir => true,
                    Component::ParentDir if depth > 0 => { depth -= 1; true }
                    _ => false,
                });
                let canonical = source_root.canonicalize().map_err(|error| io_error(source_root, error))?;
                if !inside || source.canonicalize().is_ok_and(|path| !path.starts_with(&canonical)) {
                    return Err(rejected(format!("package link {} points outside its package", relative.display())));
                }
                fsops::package_link(&source, &link, &target).map_err(|error| io_error(&target, error))?;
                continue;
            }
        };
        let meta = input.metadata().map_err(|error| io_error(&source, error))?;
        if !meta.is_file() {
            return Err(unsupported("nonregular package file"));
        }
        let mode = fsops::stage_file_mode(&source, &meta).map_err(|error| io_error(&source, error))?;
        let mut file = fsops::create_file(&target, mode, true).map_err(|error| io_error(&target, error))?;
        io::copy(&mut input, &mut file).map_err(|error| io_error(&target, error))?;
        fsops::set_mode(&target, mode).map_err(|error| io_error(&target, error))?;
    }
    Ok(())
}

fn package_parent<'a>(root: &File, path: &'a Path) -> io::Result<(Option<File>, &'a std::ffi::OsStr)> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid package relative path");
    let name = path.file_name().ok_or_else(invalid)?;
    let mut directory = None;
    for part in path.parent().ok_or_else(invalid)?.components() {
        let Component::Normal(part) = part else { return Err(invalid()) };
        directory = Some(fsops::child(directory.as_ref().unwrap_or(root), part, true)?);
    }
    Ok((directory, name))
}

fn open_package_root(path: &Path) -> Result<File, Error> {
    fsops::directory(path).map_err(|error| io_error(path, error))
}

fn open_package_file(root: &File, path: &Path) -> io::Result<File> {
    let (parent, name) = package_parent(root, path)?;
    fsops::child(parent.as_ref().unwrap_or(root), name, false)
}

fn prepare_local(pm: &mut Handle, root: &Path, package: &Package) -> Result<(), Error> {
    let args = [
        root.as_os_str().as_encoded_bytes(),
        package.content_hash.as_bytes(),
    ];
    let (status, [data]) = pm.invoke(OP_PM_PREPARE_PROJECT_TREE, &args, MAX_WIRE)?;
    if matches!(status, ERR_UNSUPPORTED | PREPARE_NEEDS_MANIFEST) {
        return Err(unsupported(format!(
            "local package layout for {}",
            package.module
        )));
    }
    if status == PREPARE_MISMATCH {
        let actual = data
            .get(1..)
            .and_then(|digest| std::str::from_utf8(digest).ok())
            .filter(|digest| valid_digest(digest))
            .ok_or_else(|| rejected("invalid prepared digest"))?;
        return Err(rejected(format!(
            "{}: expected {}, got {actual}",
            package.module, package.content_hash
        )));
    }
    if status != ERR_OK {
        return Err(rejected(format!(
            "cannot prepare local package {} (native PM status {status})",
            package.module
        )));
    }
    let expected_kind = if package.kind == "plugin" { 2 } else { 1 };
    if data.first() != Some(&expected_kind) {
        return Err(unsupported(format!(
            "local package {} does not match the locked {} kind",
            package.module, package.kind
        )));
    }
    if !package.content_hash.is_empty() && data.get(1..) != Some(package.content_hash.as_bytes()) {
        return Err(rejected("invalid prepared digest"));
    }
    Ok(())
}

fn select_package_files(pm: &mut Handle, snapshot: &Path, package: &Package, selection: &Selection, preserve_manifest: bool) -> Result<(), Error> {
    let plugin::files::Listing { paths, links } = plugin::files::list(pm, snapshot)?;
    let publish_links = (!preserve_manifest && !links.is_empty())
        .then(|| snapshot.canonicalize().map_err(|error| io_error(snapshot, error)))
        .transpose()?;
    for path in paths {
        let relative = fsops::slash(&path);
        let link = links.contains(&path);
        let output = snapshot.join(&path);
        let keep_for_projection = preserve_manifest && (plugin::MANIFESTS.contains(&relative.as_ref()) || link);
        let safe_link = !link || publish_links.as_ref().is_some_and(|root| {
            output.canonicalize().is_ok_and(|target| target.starts_with(root))
        });
        if !(keep_for_projection || safe_link && selection.package(&package.module, &relative)) {
            fs::remove_file(&output).map_err(|error| io_error(&output, error))?;
        }
    }
    Ok(())
}

fn stage_skill(snapshot: &Path, stage: &Path, entry: &Package, target: Option<&str>, global: bool) -> Result<(), Error> {
    let folder = skill_folder(entry)?;
    if let Some(target) = target {
        let skill = snapshot.join("SKILL.md");
        render_markdown_file(target, &skill, &skill, &folder)?;
    }
    #[cfg(unix)]
    fsops::set_mode(snapshot, 0o755)
        .map_err(|error| io_error(snapshot, error))?;
    stage_member(snapshot, &stage.join("skills").join(folder), global)
}

fn render_markdown_file(target: &str, source: &Path, destination: &Path, folder: &str) -> Result<(), Error> {
    let rendered = plugin::named::render_skill(target, &required_document(source)?, folder)
        .map_err(unsupported)?;
    write_rendered(destination, rendered)
}

fn write_rendered(target: &Path, rendered: String) -> Result<(), Error> {
    fs::write(target, rendered).map_err(|error| io_error(target, error))?;
    fsops::set_mode(target, 0o644)
        .map_err(|error| io_error(target, error))
}

/// `yields`: a global package gives way where another package already owns the output.
fn stage_member(source: &Path, target: &Path, yields: bool) -> Result<(), Error> {
    let parent = target.parent().unwrap();
    fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    match fsops::rename_noreplace(source, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && yields => {
            eprintln!("warning: skipped {:?} from a global package: another package already provides it", target.file_name().unwrap_or_default());
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(unsupported(format!(
            "multiple packages own output {}",
            target.display()
        ))),
        Err(error) => Err(io_error(target, error.into())),
    }
}

fn exists(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(path, error)),
    }
}

fn io_error(path: &Path, error: io::Error) -> Error {
    rejected(format!("{}: {error}", path.display()))
}

pub(super) fn claude_settings(bundle: &Path) -> Result<String, String> {
    required_document(&bundle.join("agentpack-settings.json"))
        .map_err(|error| match error {
            Error::Unsupported(reason) | Error::Refused(reason) => reason,
        })
        .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
}
