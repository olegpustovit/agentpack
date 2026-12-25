use super::{checkout, library::capture, mcp_bindings, pack, packages, snapshot::Snapshot, *};
use crate::{cli::definition::mcp::settings as mcp_settings, state::obs};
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

type Change = Result<Option<PathBuf>, Failure>;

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
    off_loop(
        g,
        request,
        call,
        move |db, home, events| edit(db, home, events, &input.directory, "add", &[input.spec], &input.preview_digest, None),
        move |g, change| installed(g, change, library, restart),
    );
}

fn prepare_install(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<(Install, bool), Failure> {
    let input: Install = read(request)?;
    if input.spec.is_empty() || !known_project_directory(g, call, Path::new(&input.directory))? {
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
        reload(g, change, true)?;
    }
    super::json(serde_json::json!({"installed": true}))
}

pub(in crate::gateway) fn remove(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Remove {
        directory: String,
        module: String,
    }
    let input: Remove = read(request)?;
    if !known_project_directory(g, call, Path::new(&input.directory))? {
        return Err((404, "project folder not found"));
    }
    if input.module.trim().is_empty() {
        return Err((400, "choose a direct package dependency"));
    }
    let change = edit(g.db, g.archive.home, &g.events, &input.directory, "remove", &[input.module], "", None)?;
    reload(g, change, false)
        .map_err(|_| (502, "Package removed, but a session could not reload."))?;
    Ok(Response::from_data(Vec::new()).with_status_code(204))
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
    off_loop(
        g,
        request,
        call,
        move |db, home, events| {
            let settings = (!input.servers.is_empty()
                || !input.remove_mcp.is_empty()
                || !input.rename_mcp.is_empty()
                || !input.mcp_enabled.is_empty()
                || input.logins.as_ref().is_some_and(|urls| !urls.is_empty())
                || input.plugin_logins.as_ref().is_some_and(|plugins| !plugins.is_empty()))
            .then_some(&input);
            edit(db, home, events, &input.directory, "add", &input.add, "", settings)
        },
        |g, change| {
            reload(g, change?, false)
                .map_err(|_| (502, "A session could not reload. Save again to retry."))?;
            Ok(Response::from_data(Vec::new()).with_status_code(204))
        },
    );
}

fn prepare_settings(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Settings, Failure> {
    let mut input: Settings = read(request)?;
    let directory = Path::new(&input.directory);
    let browser = matches!(
        call.caller,
        Caller::Browser
            | Caller::Peer {
                forwarded: true,
                account: true
            }
    );
    if !directory.is_absolute()
        || !directory.is_dir()
        || !browser && !known_project_directory(g, call, directory)?
    {
        return Err((400, "choose an available project folder"));
    }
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
    action: &str,
    specs: &[String],
    expected: &str,
    settings: Option<&Settings>,
) -> Result<Option<PathBuf>, Failure> {
    if specs.is_empty() && settings.is_none() {
        return Ok(None);
    }
    let workspace = checkout::canonical(Path::new(directory)).map_err(|_| FAILED)?;
    let node = mesh::node_id(db)?;
    let mut definition = packages::definition(home, &workspace, &node)?;
    let (repo, repo_definition) = checkout::definition(&workspace);
    let creates_definition =
        action == "add" && (!specs.is_empty() || settings.is_some_and(|s| !s.servers.is_empty()));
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
    let original = pack::journal::Journal::from_snapshot(&definition, before)?;
    let before_mcp = settings
        .filter(|settings| !specs.is_empty() && !settings.start_account.is_empty())
        .map(|_| mcp_settings::project_entries(home, &workspace, &definition))
        .transpose()?;
    for spec in specs {
        let mut edit_one = || -> Result<(), Failure> {
            if action == "add" && spec.trim().starts_with("library/") {
                check_saved_install(db, home, &workspace, &definition, spec.trim())?;
            }
            crate::cli::definition::edit_dependency(home, &workspace, &definition, action, spec)
        };
        if let Err(failure) = edit_one() {
            original.restore()?;
            return Err(failure);
        }
    }
    if let Some(settings) = settings {
        if let Err(failure) = mcp_settings::apply(
            home,
            &workspace,
            &definition,
            &settings.servers,
            &settings.remove_mcp,
            &settings.rename_mcp,
            &settings.mcp_enabled,
            settings.plugin_logins.as_ref().unwrap(),
        ) {
            original.restore()?;
            return Err(failure);
        }
    }
    let saved = (|| {
        let after = Snapshot::read(&definition)?;
        let mut bindings = Vec::new();
        if let Some(settings) = settings {
            let urls = settings.logins.as_ref().unwrap();
            let mut plugins = settings.plugin_logins.as_ref().unwrap().clone();
            if let Some(before) = &before_mcp {
                plugins.extend(mcp_bindings::for_started_plugins(
                    db, home, &workspace, &definition, &settings.start_account, before,
                )?);
            }
            if !urls.is_empty() || !plugins.is_empty() {
                super::super::credentials::mcp::write_index(db, home)?;
                bindings = mcp_bindings::prepare(home, &definition, urls, &plugins)?;
                mcp_bindings::apply(&bindings)?;
            }
        }
        Ok((after, bindings))
    })();
    let (after, bindings) = match saved {
        Ok(saved) => saved,
        Err(failure) => {
            original.restore()?;
            return Err(failure);
        }
    };
    let definition_changed = after.manifest != original.manifest || after.lock != original.lock;
    if let Some(first) = initial {
        if first.publish().is_err() {
            mcp_bindings::restore(&bindings)?;
            return Err(FAILED);
        }
    } else if let Some((checkout, key, root, id, _guard)) =
        mirror.filter(|_| definition_changed && after.manifest.is_some() && after.lock.is_some())
    {
        let input = capture::Input {
            directory: checkout.to_string_lossy().into_owned(),
            agentpack_id: if id.is_empty() {
                pack::keyed_id(&key)
            } else {
                id
            },
            ..Default::default()
        };
        let result = match capture::capture(db, &definition, &node, &input, None) {
            Ok(value) => value,
            Err(failure) => {
                let binding_restore = mcp_bindings::restore(&bindings);
                original.restore()?;
                binding_restore?;
                return Err(failure);
            }
        };
        let snapshot = pack::journal::Journal::from_snapshot(&definition, after)?;
        let location = if root == definition {
            "agentpack"
        } else {
            "repo"
        };
        pack::moves::publish_mirror(
            db,
            &root,
            &snapshot,
            &result.revision.id,
            &key,
            &result.agentpack.id,
            &result.agentpack.name,
            location,
        )?;
        pack::bind_project(db, home, &root, checkout, &node, &key)?;
    }
    if pack::path_base(home, &definition, &workspace) == definition {
        capture::capture_enabled(db, home, &definition, &workspace)?;
    }
    let changed = definition_changed || !bindings.is_empty();
    if changed {
        events.emit(events::Message::topic("projects"));
    }
    // A previous request may have saved the definition and failed before reloading.
    Ok(Some(definition))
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

pub(in crate::gateway) fn reload(
    g: &mut Gateway,
    definition: Option<PathBuf>,
    background: bool,
) -> Result<(), Failure> {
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
    let mut workers = Vec::new();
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
        if effective == definition {
            if let Some(record) = super::super::sessions::worker_record(home, &id)? {
                let mode = if mode.is_empty() {
                    "default".into()
                } else {
                    mode
                };
                workers.push((
                    id,
                    record,
                    acp,
                    path.to_owned(),
                    target,
                    mode,
                    recorded != effective,
                ));
            }
        }
    }
    if workers.is_empty() {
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
        for (id, worker, acp, workspace, target, mode, moved) in workers {
            if !worker
                .state()
                .is_ok_and(|state| state.running && !state.restarting && (acp || state.interactive))
            {
                continue;
            }
            let preparation = (|| {
                if !moved
                    && environment_current(&home, &id, &definition, &workspace, &mode, &target)?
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
                    report(&id, &format!("Could not stage a worker's project before reloading: {error}"));
                    return Err(FAILED);
                }
            }
        }
        let mut failed = false;
        for (id, worker) in pending {
            let mut random = [0; 16];
            if getrandom::fill(&mut random).is_ok() {
                let operation: String = random.iter().map(|b| format!("{b:02x}")).collect();
                if worker
                    .control(
                        "restart?when=idle",
                        Some(&operation),
                        std::time::Duration::from_secs(5),
                    )
                    .is_ok()
                {
                    continue;
                }
            }
            report(&id, "Could not reload a worker after its project changed");
            failed = true;
        }
        if failed {
            Err(FAILED)
        } else {
            Ok(())
        }
    };
    if background {
        std::thread::Builder::new()
            .name("package-reload".into())
            .spawn(restart)
            .map_err(|_| FAILED)?;
        Ok(())
    } else {
        restart()
    }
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
