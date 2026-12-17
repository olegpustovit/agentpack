use super::{checkout, library::capture, pack, packages, snapshot::Snapshot, *};
use crate::{cli::definition::mcp::settings as mcp_settings, state::obs};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

const FAILED: Failure = (500, "gateway operation failed");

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

pub(in crate::gateway) fn install(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let input: Install = read(request)?;
    if input.spec.is_empty() || !recent_directory(g.db, Path::new(&input.directory))? {
        return Err((400, "choose a recent folder and package"));
    }
    if input.spec.trim().starts_with("library/") && !account(g.db, call)?.owner {
        return Err((404, "404 page not found"));
    }
    let change = edit(
        g,
        &input.directory,
        "add",
        &[input.spec],
        &input.preview_digest,
        None,
    )?;
    if input.restart.unwrap_or(true) {
        reload(g, change, true)?;
    }
    super::json(serde_json::json!({"installed": true}))
}

pub(in crate::gateway) fn remove(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Remove {
        directory: String,
        module: String,
    }
    let input: Remove = read(request)?;
    if !recent_directory(g.db, Path::new(&input.directory))? {
        return Err((404, "project folder not found"));
    }
    if input.module.trim().is_empty() {
        return Err((400, "choose a direct package dependency"));
    }
    let change = edit(g, &input.directory, "remove", &[input.module], "", None)?;
    reload(g, change, false)
        .map_err(|_| (502, "Package removed, but a session could not reload."))?;
    Ok(Response::from_data(Vec::new()).with_status_code(204))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    directory: String,
    add: Vec<String>,
    servers: Vec<mcp_settings::Server>,
    rename_mcp: BTreeMap<String, String>,
    remove_mcp: Vec<String>,
    logins: Option<BTreeMap<String, String>>,
    plugin_logins: Option<BTreeMap<String, Value>>,
    mcp_enabled: BTreeMap<String, bool>,
}

pub(in crate::gateway) fn settings(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let input: Settings = read(request)?;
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
        || !browser && !recent_directory(g.db, directory)?
    {
        return Err((400, "choose an available project folder"));
    }
    for server in &input.servers {
        server.validate()?;
    }
    if input.logins.as_ref().is_some_and(|v| !v.is_empty())
        || input.plugin_logins.as_ref().is_some_and(|v| !v.is_empty())
    {
        return Err((
            503,
            "project MCP login bindings are unavailable on this machine",
        ));
    }
    let settings = (!input.servers.is_empty()
        || !input.remove_mcp.is_empty()
        || !input.rename_mcp.is_empty()
        || !input.mcp_enabled.is_empty())
    .then_some(&input);
    let change = edit(g, &input.directory, "add", &input.add, "", settings)?;
    reload(g, change, false)
        .map_err(|_| (502, "A session could not reload. Save again to retry."))?;
    Ok(Response::from_data(Vec::new()).with_status_code(204))
}

fn edit(
    g: &mut Gateway,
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
    let home = g.archive.home;
    let node = mesh::node_id(g.db)?;
    let mut definition = packages::definition(home, &workspace, &node)?;
    let (repo, repo_definition) = checkout::definition(&workspace);
    let creates_definition =
        action == "add" && (!specs.is_empty() || settings.is_some_and(|s| !s.servers.is_empty()));
    let initial = if creates_definition && repo_definition.is_none() && definition == workspace {
        pack::InitialInstall::begin(home, &workspace).map_err(|_| FAILED)?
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
        let state = pack::status(g.db, home, &key, checkout)?;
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
    for spec in specs {
        if let Err(failure) =
            crate::cli::definition::edit_dependency(home, &workspace, &definition, action, spec)
        {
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
        ) {
            original.restore()?;
            return Err(failure);
        }
    }
    let after = Snapshot::read(&definition)?;
    let changed = after.manifest != original.manifest || after.lock != original.lock;
    if let Some(first) = initial {
        first.publish().map_err(|_| FAILED)?;
    } else if let Some((checkout, key, root, id, _guard)) =
        mirror.filter(|_| after.manifest.is_some() && after.lock.is_some())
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
        let result = match capture::capture(g.db, &definition, &node, &input, None) {
            Ok(value) => value,
            Err(failure) => {
                original.restore()?;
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
            g.db,
            &root,
            &snapshot,
            &result.revision.id,
            &key,
            &result.agentpack.id,
            &result.agentpack.name,
            location,
        )?;
        pack::bind_project(g.db, home, &root, checkout, &node, &key)?;
    }
    if changed {
        g.events.emit(events::Message::topic("projects"));
    }
    Ok(changed.then_some(definition))
}

pub(super) fn reload(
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
        b"SELECT id, directory, definition_root, transport FROM sessions WHERE node_id=? AND ended_at=0 AND transport<>'shell'",
        &[&text_param(&node)],
        4,
        |row| {
            sessions.push((db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| FAILED)?;
    let mut workers = Vec::new();
    for (id, directory, recorded, transport) in sessions {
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
                workers.push((id, record, acp));
            }
        }
    }
    if workers.is_empty() {
        return Ok(());
    }
    let logs = g.logs.hook.logs();
    let parent = trace_parent(g);
    let restart = move || {
        let mut failed = false;
        for (id, worker, acp) in workers {
            if !worker
                .state()
                .is_ok_and(|state| state.running && !state.restarting && (acp || state.interactive))
            {
                continue;
            }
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
            let mut event = obs::Event::new(
                &logs.node,
                "gateway",
                "background",
                "gateway.package_reload",
                &parent,
            );
            event.session_id = id;
            event.fail("Could not reload a worker after its project changed");
            logs.record(event);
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
