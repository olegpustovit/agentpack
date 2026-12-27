mod undo;

use super::{checkout, library::capture, mcp_bindings, pack, packages, snapshot::Snapshot, *};
use crate::{cli::definition::mcp::settings as mcp_settings, state::obs};
use crate::cli::definition::{github, package::update};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const FAILED: Failure = (500, "gateway operation failed");
const SOURCE_CONFLICT: Failure = (409, "A selected item has a packaging conflict.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Install {
    directory: String,
    spec: String,
    #[serde(default)]
    restart: Option<bool>,
    #[serde(default)]
    preview_digest: String,
}

pub(in crate::gateway) enum Edit<'a> {
    Add(&'a [String], &'a str, Option<&'a Settings>),
    Remove(&'a str),
    Undo(&'a str, Option<&'a str>),
    Update(&'a [update::Target]),
}

#[derive(Default)]
pub(in crate::gateway) struct Edited {
    pub definition: Option<PathBuf>,
    updated: Vec<Value>,
    undo: Option<String>,
}

type Change = Result<Edited, Failure>;

/// Edits off the gateway's main loop, since resolving asks GitHub or a registry, then finishes on it.
fn off_loop(
    g: &mut Gateway,
    request: Request,
    call: &Call,
    edit: impl FnOnce(&mut Handle, &Path, &events::Hub) -> Change + Send + 'static,
    finish: impl FnOnce(&mut Gateway, Change) -> Result<Reply, Failure> + Send + 'static,
) {
    let (sender, events) = (g.mesh.sender.clone(), g.events.clone());
    let current = std::sync::Arc::clone(&g.logs.hook.current.borrow());
    call.background(g, request, move |home, _| {
        let change = crate::gateway::sessions::connection()
            .map_err(|_| UNAVAILABLE)
            .and_then(|mut db| edit(&mut db, home, &events));
        let (tx, rx) = std::sync::mpsc::channel();
        sender.post(Box::new(move |g, _| {
            // What finishing records belongs to this request's trace.
            let previous = g.logs.hook.current.replace(current);
            let reply = finish(g, change);
            if let Err((500.., message)) = &reply {
                record_failure(g, message);
            }
            g.logs.hook.current.replace(previous);
            let _ = tx.send(reply);
        }));
        rx.recv().unwrap_or(Err(UNAVAILABLE))
    });
}

pub(in crate::gateway) fn install(g: &mut Gateway, mut request: Request, call: &Call) {
    let (input, library) = match prepare_install(g, &mut request, call) {
        Ok(input) => input,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let restart = input.restart.unwrap_or(true);
    let known = project_access(g, call);
    off_loop(
        g,
        request,
        call,
        move |db, home, events| {
            if !known(db, home, Path::new(&input.directory))? {
                return Err((400, "choose a recent folder and package"));
            }
            edit(db, home, events, &input.directory, Edit::Add(&[input.spec], &input.preview_digest, None))
        },
        move |g, change| installed(g, change, library, restart),
    );
}

fn prepare_install(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<(Install, bool), Failure> {
    let input: Install = read(request)?;
    if input.spec.is_empty() {
        return Err((400, "choose a recent folder and package"));
    }
    let library = input.spec.trim().starts_with("library/");
    if library && !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    Ok((input, library))
}

fn installed(g: &mut Gateway, change: Change, library: bool, restart: bool) -> Result<Reply, Failure> {
    let change = match change {
        Err(SOURCE_CONFLICT) if library => return artifacts::artifact_result(g, 409, "source_conflict", SOURCE_CONFLICT.1),
        Err(pack::journal::CHANGED) if library => return artifacts::artifact_result(g, 409, "source_changed", "List the folder again and review the current selection."),
        Err((503, message)) if library => return artifacts::artifact_result(g, 503, "revision_unavailable", message),
        Err((409, "The Library package was removed.")) if library => return artifacts::artifact_result(g, 409, "library_removed", "The Library package was removed."),
        change => change?,
    };
    if restart {
        reload(g, change.definition)?;
    }
    let mut reply = serde_json::json!({"installed": true});
    if !change.updated.is_empty() {
        reply["updated"] = change.updated.into();
    }
    super::json(reply)
}

pub(in crate::gateway) fn update(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Update {
        directory: String,
        modules: Vec<update::Target>,
    }
    let input: Update = match read(&mut request) {
        Ok(input) => input,
        Err(error) => return call.finish(request, Err(error)),
    };
    let known = project_access(g, call);
    off_loop(g, request, call, move |db, home, events| {
        if !known(db, home, Path::new(&input.directory))? {
            return Err((404, "project folder not found"));
        }
        edit(db, home, events, &input.directory, Edit::Update(&input.modules))
    }, |g, change| installed(g, change, false, true));
}

pub(in crate::gateway) fn remove(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Remove {
        directory: String,
        module: String,
    }
    let input: Remove = match read(&mut request) {
        Ok(input) => input,
        Err(error) => return call.finish(request, Err(error)),
    };
    if input.module.trim().is_empty() {
        return call.finish(request, Err((400, "choose a direct package dependency")));
    }
    let known = project_access(g, call);
    off_loop(g, request, call, move |db, home, events| {
        if !known(db, home, Path::new(&input.directory))? {
            return Err((404, "project folder not found"));
        }
        edit(db, home, events, &input.directory, Edit::Remove(&input.module))
    }, saved);
}

fn saved(g: &mut Gateway, change: Change) -> Result<Reply, Failure> {
    let change = change?;
    reload(g, change.definition)?;
    match change.undo {
        Some(id) => super::json(serde_json::json!({"undo":id})),
        None => Ok(Response::from_data(Vec::new()).with_status_code(204)),
    }
}

pub(in crate::gateway) fn undo(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Undo {
        directory: String,
        undo: String,
    }
    let input: Undo = match read(&mut request) {
        Ok(input) => input,
        Err(error) => return call.finish(request, Err(error)),
    };
    let known = project_access(g, call);
    let owner = account(g.db, call).ok().filter(|a| a.owner).map(|a| a.email);
    off_loop(g, request, call, move |db, home, events| {
        if !known(db, home, Path::new(&input.directory))? {
            return Err((404, "project folder not found"));
        }
        edit(db, home, events, &input.directory, Edit::Undo(&input.undo, owner.as_deref()))
    }, |g, change| installed(g, change, false, true));
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(in crate::gateway) struct Settings {
    directory: String,
    add: Vec<String>,
    servers: Vec<mcp_settings::Server>,
    rename_mcp: BTreeMap<String, String>,
    remove_mcp: Vec<String>,
    logins: Option<BTreeMap<String, String>>,
    plugin_logins: Option<BTreeMap<String, mcp_settings::PluginLogin>>,
    mcp_enabled: BTreeMap<String, bool>,
    #[serde(skip)]
    start_account: String,
}

impl Settings {
    pub(in crate::gateway) fn for_start(servers: Vec<mcp_settings::Server>, account: String) -> Self {
        Self {
            servers,
            logins: Some(BTreeMap::new()),
            plugin_logins: Some(BTreeMap::new()),
            start_account: account,
            ..Self::default()
        }
    }
}

pub(in crate::gateway) fn settings(g: &mut Gateway, mut request: Request, call: &Call) {
    let input = match prepare_settings(g, &mut request, call) {
        Ok(input) => input,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let browser = matches!(call.caller, Caller::Browser | Caller::Peer { forwarded: true, account: true });
    let known = project_access(g, call);
    off_loop(
        g,
        request,
        call,
        move |db, home, events| {
            let directory = Path::new(&input.directory);
            if !directory.is_absolute() || !directory.is_dir() || !browser && !known(db, home, directory)? {
                return Err((400, "choose an available project folder"));
            }
            let settings = (!input.servers.is_empty()
                || !input.remove_mcp.is_empty()
                || !input.rename_mcp.is_empty()
                || !input.mcp_enabled.is_empty()
                || input.logins.as_ref().is_some_and(|urls| !urls.is_empty())
                || input.plugin_logins.as_ref().is_some_and(|plugins| !plugins.is_empty()))
            .then_some(&input);
            edit(db, home, events, &input.directory, Edit::Add(&input.add, "", settings))
        },
        saved,
    );
}

fn prepare_settings(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Settings, Failure> {
    let mut input: Settings = read(request)?;
    for server in &input.servers {
        server.validate()?;
    }
    let urls = input.logins.get_or_insert_default();
    let plugins = input.plugin_logins.get_or_insert_default();
    mcp_bindings::validate(g.db, call, urls, plugins)?;
    Ok(input)
}

pub(in crate::gateway) fn edit(
    db: &mut Handle,
    home: &Path,
    events: &events::Hub,
    directory: &str,
    edit: Edit<'_>,
) -> Change {
    let (specs, expected, settings) = match edit {
        Edit::Add([], _, None) => return Ok(Edited::default()),
        Edit::Add(specs, expected, settings) => (specs, expected, settings),
        _ => (&[][..], "", None),
    };
    let workspace = checkout::canonical(Path::new(directory)).map_err(|_| FAILED)?;
    let node = mesh::node_id(db)?;
    let mut definition = packages::definition(home, &workspace, &node)?;
    let (repo, repo_definition) = checkout::definition(&workspace);
    let creates_definition =
        !specs.is_empty() || settings.is_some_and(|s| !s.servers.is_empty());
    let initial = if creates_definition && repo_definition.is_none() && definition == workspace {
        pack::InitialInstall::begin(home, &workspace)
            .map_err(|_| (409, "This project's pack is still being set up on this machine. Try again in a minute."))?
    } else {
        None
    };
    let in_checkout = initial.is_none()
        && repo.is_some()
        && (repo_definition
            .as_ref()
            .is_some_and(|root| **root == definition)
            || pack::path_base(home, &definition, &workspace) != definition);
    if let Some(first) = &initial {
        definition = first.root().to_owned();
    }
    let _guard = initial
        .is_none()
        .then(|| checkout::mutation_lock(home, &definition))
        .transpose()
        .map_err(|_| FAILED)?;
    let mirror = if in_checkout {
        let checkout = repo.ok_or(FAILED)?;
        let key = checkout::key(checkout, &node).ok_or(FAILED)?;
        let root = checkout::folded_root(home, &key);
        let state = pack::status(db, home, &key, checkout)?;
        if state.heads.len() > 1 || state.location == "repo" && definition == root {
            return Err((409, "Resolve the project pack state before editing"));
        }
        if state.location == "agentpack" && definition != root {
            // Checked-out files take priority and are kept local until pack conflict resolution.
            None
        } else {
            let guard = (root != definition)
                .then(|| checkout::mutation_lock(home, &root))
                .transpose()
                .map_err(|_| FAILED)?;
            pack::moves::clean_mirror(&root)?;
            Some((checkout, key, root, state.agentpack_id, guard))
        }
    } else {
        None
    };
    let before = Snapshot::read(&definition)?;
    if !expected.is_empty() {
        let operation = format!("install:{}", &specs[0]);
        let mut digest = before.digest(&definition, &operation);
        if before.manifest.is_none() && before.lock.is_none() && initial.is_some() {
            digest = Snapshot::read(&workspace)?.digest(&workspace, &operation);
        }
        if digest != expected {
            return Err(pack::journal::CHANGED);
        }
    }
    let mut original = pack::journal::Journal::from_snapshot(&definition, before)?;
    if mirror.as_ref().is_some_and(|(_, _, root, _, _)| root == &definition) {
        original.track_mirror()?;
    }
    let before_mcp = settings
        .filter(|settings| !specs.is_empty() && !settings.start_account.is_empty())
        .map(|_| mcp_settings::project_entries(home, &workspace, &definition))
        .transpose()?;
    let mut result = Edited::default();
    let saved = (|| {
        let mut bindings = Vec::new();
        match edit {
            Edit::Undo(id, owner) => bindings = undo::restore(db, home, &workspace, &definition, id, owner)?,
            Edit::Update(targets) => {
                let mut pm = libraries::load_pinned("pm").and_then(|lib| lib.allocate()).map_err(|_| FAILED)?;
                result.updated = update::apply(&mut pm, home, &workspace, &definition, targets, &mut github::Client::new(home))?;
            }
            Edit::Remove(module) => {
                crate::cli::definition::edit_dependency(home, &workspace, &definition, "remove", module)?;
            }
            Edit::Add(..) => {
                for spec in specs {
                    if spec.trim().starts_with("library/") {
                        check_saved_install(db, home, &workspace, &definition, spec.trim())?;
                    }
                    crate::cli::definition::edit_dependency(home, &workspace, &definition, "add", spec)?;
                }
            }
        }
        if let Some(settings) = settings {
            mcp_settings::apply(
                home, &workspace, &definition, &settings.servers, &settings.remove_mcp,
                &settings.rename_mcp, &settings.mcp_enabled, settings.plugin_logins.as_ref().unwrap(),
            )?;
        }
        let after = Snapshot::read(&definition)?;
        let mut urls = settings.and_then(|s| s.logins.clone()).unwrap_or_default();
        let removal = undo::removed(&edit, home, &workspace, &original, &after, &mut urls)?;
        if let Some(settings) = settings {
            let mut plugins = settings.plugin_logins.as_ref().unwrap().clone();
            if let Some(before) = &before_mcp {
                plugins.extend(mcp_bindings::for_started_plugins(
                    db, home, &workspace, &definition, &settings.start_account, before,
                )?);
            }
            if !urls.is_empty() || !plugins.is_empty() {
                super::super::credentials::mcp::write_index(db, home)?;
                bindings = mcp_bindings::prepare(home, &definition, &urls, &plugins)?;
            }
        }
        mcp_bindings::apply(&bindings)?;
        Ok((after, bindings, removal))
    })();
    let (after, bindings, removal) = match saved {
        Ok(saved) => saved,
        Err(failure) => {
            if !Snapshot::read(&definition).is_ok_and(|now| now.manifest == original.manifest && now.lock == original.lock) {
                original.restore()?;
            }
            return Err(failure);
        }
    };
    let definition_changed = after.manifest != original.manifest || after.lock != original.lock;
    let first_install = initial.is_some();
    let mut mirror_before = None;
    let publish = (|| {
        if let Some(first) = initial {
            if first.publish().is_err() {
                return Err(FAILED);
            }
        } else if let Some((checkout, key, root, id, _guard)) =
            mirror.as_ref().filter(|_| definition_changed && after.manifest.is_some() && after.lock.is_some())
        {
            let input = capture::Input {
                directory: checkout.to_string_lossy().into_owned(),
                agentpack_id: if id.is_empty() {
                    pack::keyed_id(key)
                } else {
                    id.clone()
                },
                ..Default::default()
            };
            let result = capture::capture(db, &definition, &node, &input, None)?;
            let snapshot = pack::journal::Journal::from_snapshot(&definition, after)?;
            let location = if *root == definition {
                "agentpack"
            } else {
                let mut journal = pack::journal::Journal::from_snapshot(root, Snapshot::read(root)?)?;
                journal.track_mirror()?;
                mirror_before = Some(journal);
                "repo"
            };
            pack::moves::publish_mirror(
                db,
                root,
                &snapshot,
                &result.revision.id,
                key,
                &result.agentpack.id,
                &result.agentpack.name,
                location,
            )?;
            pack::bind_project(db, home, root, checkout, &node, key)?;
        }
        if pack::path_base(home, &definition, &workspace) == definition {
            capture::capture_enabled(db, home, &definition, &workspace)?;
        }
        Ok(())
    })();
    if let Err(failure) = publish {
        let binding_restore = mcp_bindings::restore(&bindings);
        let mirror_restore = mirror_before.map(|journal| journal.restore()).transpose();
        if !first_install { original.restore()?; }
        mirror_restore?;
        binding_restore?;
        return Err(failure);
    }
    let changed = definition_changed || !bindings.is_empty();
    if changed {
        events.emit(events::Message::topic("projects"));
    }
    if let Some(removed) = removal { result.undo = Some(removed.remember(original)); }
    if let Edit::Undo(id, _) = edit { undo::forget(&definition, id); }
    // A previous request may have saved the definition and failed before reloading.
    result.definition = Some(definition);
    Ok(result)
}

fn check_saved_install(db: &mut Handle, home: &Path, workspace: &Path, definition: &Path, spec: &str) -> Result<(), Failure> {
    let (offer, revision) = library::saved::cache::resolve(db, spec, true)?;
    let selection: BTreeSet<_> = revision.saved_package.items.iter().map(|item| item.id.to_uppercase()).collect();
    if artifacts::inventory::discover(workspace)?.iter().any(|item| selection.contains(&item.id.to_uppercase())) {
        return Err(SOURCE_CONFLICT);
    }
    let Some(lock) = packages::read_optional(&definition.join("pack.lock"))? else { return Ok(()); };
    let mut pm = libraries::load_pinned("pm").and_then(|lib| lib.allocate()).map_err(|_| UNAVAILABLE)?;
    if !artifacts::inventory::providers(&mut pm, home, &lock, selection.iter().map(String::as_str), Some(&offer.module)).map_err(|_| SOURCE_CONFLICT)? {
        return Err(SOURCE_CONFLICT);
    }
    Ok(())
}

/// Restarts the idle chats that use a changed definition, beside the gateway's main loop: the change is saved already, and a chat
/// this misses reloads at its next message.
pub(in crate::gateway) fn reload(g: &mut Gateway, definition: Option<PathBuf>) -> Result<(), Failure> {
    let Some(definition) = definition else {
        return Ok(());
    };
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let mut sessions = Vec::new();
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT id, directory, definition_root, transport, harness, mode FROM sessions WHERE node_id=? AND ended_at=0 AND transport<>'shell'",
        &[&text_param(&node)],
        6,
        |row| {
            sessions.push((db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| FAILED)?;
    if sessions.is_empty() {
        return Ok(());
    }
    let logs = g.logs.hook.logs();
    let parent = trace_parent(g);
    let home = home.to_owned();
    let restart = move || {
        let mut pending = Vec::new();
        let mut staged = BTreeSet::new();
        let report = |id: &str, message: &str| {
            let mut event = obs::Event::new(
                &logs.node,
                "gateway",
                "background",
                "gateway.package_reload",
                &parent,
            );
            event.session_id = id.to_owned();
            event.fail(message);
            logs.record(event);
        };
        let mut pm = None;
        let home = home.as_path();
        for (id, directory, recorded, transport, target, mode) in sessions {
            let path = Path::new(&directory);
            if !path.is_absolute() || protected::background_read_blocked(path) {
                continue;
            }
            let recorded = if recorded.is_empty() {
                path
            } else {
                Path::new(&recorded)
            };
            let acp = transport == "acp";
            let checkout = checkout::definition(path).0.unwrap_or(path);
            let managed = recorded == path
                || recorded == checkout
                || pack::path_base(home, recorded, path) != recorded;
            let effective = if acp && managed {
                packages::definition(home, path, &node).unwrap_or_else(|_| recorded.to_owned())
            } else {
                recorded.to_owned()
            };
            if effective != definition { continue; }
            let worker = match super::super::sessions::worker_record(home, &id) {
                Ok(Some(worker)) => worker,
                Ok(None) => continue,
                Err((_, message)) => {
                    report(&id, message);
                    continue;
                }
            };
            let moved = recorded != effective;
            let workspace = path.to_owned();
            let mode = if mode.is_empty() { "default".into() } else { mode };
            if !worker
                .state()
                .is_ok_and(|state| state.running && !state.restarting && (acp || state.interactive))
            {
                continue;
            }
            let preparation = (|| {
                if !moved
                    && environment_current(home, &id, &definition, &workspace, &mode, &target)?
                {
                    return Ok(false);
                }
                if staged.insert((workspace.clone(), mode.clone())) {
                    if pm.is_none() {
                        pm = Some(libraries::load_pinned("pm")?.allocate()?);
                    }
                    crate::pm::frozen::synchronize(
                        pm.as_mut().unwrap(),
                        &definition,
                        &workspace,
                        &mode,
                        crate::pm::frozen::SyncOptions {
                            frozen: true,
                            strict_external: true,
                            ..Default::default()
                        },
                    )?;
                }
                Ok::<_, String>(true)
            })();
            match preparation {
                Ok(true) => pending.push((id, worker)),
                Ok(false) => (),
                Err(error) => {
                    staged.remove(&(workspace, mode));
                    report(&id, &format!("Could not stage a worker's project before reloading: {error}"));
                }
            }
        }
        for (id, worker) in pending {
            let mut random = [0; 16];
            if getrandom::fill(&mut random).is_ok() {
                let operation: String = random.iter().map(|b| format!("{b:02x}")).collect();
                if worker
                    .control(
                        "restart?when=idle",
                        Some(&operation),
                        // A worker answers once its agent is up again.
                        std::time::Duration::from_secs(60),
                    )
                    .is_ok()
                {
                    continue;
                }
            }
            report(&id, "Could not reload a worker after its project changed");
        }
    };
    std::thread::Builder::new()
        .name("package-reload".into())
        .spawn(restart)
        .map_err(|_| FAILED)?;
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct WorkerEnvironment {
    stamp: String,
    digest: String,
}

fn environment_current(
    home: &Path,
    id: &str,
    definition: &Path,
    workspace: &Path,
    mode: &str,
    target: &str,
) -> Result<bool, String> {
    let recorded =
        crate::gateway::worker_conversation::read_private_session_file(home, id, "environment")
            .ok()
            .and_then(|bytes| serde_json::from_slice::<WorkerEnvironment>(&bytes).ok())
            .unwrap_or_default();
    if recorded.digest.len() != 64 || !recorded.digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Ok(false);
    }
    let stamp = crate::launch::current_launch_stamp(definition, workspace, mode, target)?;
    if recorded.stamp == stamp {
        return Ok(true);
    }
    Ok(
        crate::launch::selected_environment(definition, workspace, mode, target)?.digest
            == recorded.digest,
    )
}
