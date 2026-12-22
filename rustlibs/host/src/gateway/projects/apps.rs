use super::{
    apps_config::{self, AppProject, Entry, Spec},
    checkout, *,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf};

mod vault;
mod worker;
pub(in crate::gateway) use vault::environment;
pub(in crate::gateway) use worker::reap_apps;

const UNAVAILABLE_APP: Failure = (404, "Project apps unavailable");
const CREDENTIAL_NEEDED: Failure = (
    409,
    "Choose a connected GitHub identity from this account using list_secrets or Settings → Vault",
);

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Input {
    directory: String,
    #[serde(deserialize_with = "present")]
    app: Option<Value>,
    #[serde(deserialize_with = "present")]
    entry: Option<Value>,
    #[serde(deserialize_with = "present")]
    credential_id: Option<Value>,
    restart: bool,
    request_id: String,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize)]
struct Instance {
    node_id: String,
    directory: PathBuf,
    name: String,
    project_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    run_id: String,
    #[serde(skip_serializing)]
    account_id: String,
    state: String,
    #[serde(skip_serializing_if = "zero")]
    port: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    url_path: String,
    #[serde(skip_serializing_if = "zero")]
    started_at: i64,
    #[serde(skip_serializing_if = "zero")]
    updated_at: i64,
    #[serde(skip_serializing_if = "zero")]
    ended_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    trace_id: String,
}

fn zero(i: &i64) -> bool {
    *i == 0
}

const INSTANCE: &str = "SELECT json_object('node_id',node_id,'directory',directory,'name',name,'project_key',project_key,'run_id',run_id,'account_id',account_id,'state',state,'port',port,'url_path',url_path,'started_at',started_at,'updated_at',updated_at,'ended_at',ended_at,'exit_code',exit_code,'error_code',error_code,'trace_id',trace_id) FROM app_instances";

fn instance(
    db: &mut Handle,
    directory: &Path,
    name: &str,
    node: &str,
) -> Result<Option<Instance>, Failure> {
    let sql = format!("{INSTANCE} WHERE directory=? AND name=? AND node_id=?");
    scalar(
        db,
        sql.as_bytes(),
        &[
            &text_param(&directory.to_string_lossy()),
            &text_param(name),
            &text_param(node),
        ],
    )?
    .map(|s| serde_json::from_str(&s).map_err(|_| UNAVAILABLE))
    .transpose()
}

fn instances(
    db: &mut Handle,
    project: &str,
    node: &str,
    account: &str,
) -> Result<Vec<Instance>, Failure> {
    let sql = format!(
        "{INSTANCE} WHERE project_key=? AND node_id=? AND account_id=? ORDER BY directory,name"
    );
    let mut list = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        &[
            &text_param(project),
            &text_param(node),
            &text_param(account),
        ],
        1,
        |r| {
            let item = serde_json::from_str(&db_string(r)?).map_err(|_| "invalid app instance")?;
            list.push(item);
            Ok(())
        },
    )
    .map_err(|_| (500, "Cannot list app instances"))?;
    Ok(list)
}

fn app_host(g: &mut Gateway, request: &Request, call: &Call) -> String {
    let host = unique_header(request, "Host")
        .ok()
        .flatten()
        .unwrap_or_default();
    let local = host.is_empty()
        || url::Url::parse(&format!("http://{host}"))
            .ok()
            .and_then(|url| {
                Some(match url.host()? {
                    url::Host::Domain(domain) => domain == "localhost",
                    url::Host::Ipv4(ip) => ip.is_loopback(),
                    url::Host::Ipv6(ip) => ip.is_loopback(),
                })
            })
            .unwrap_or(false);
    if call.peer.is_none() && local {
        return "localhost".into();
    }
    let Some(ip) = g
        .mesh
        .snapshot()
        .and_then(|status| status.me.address())
    else {
        return String::new();
    };
    match ip.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    }
}

fn instance_view(instance: &Instance, host: &str) -> Result<Value, Failure> {
    let mut value = serde_json::to_value(instance).map_err(|_| UNAVAILABLE)?;
    if instance.state == "running" && instance.port != 0 && !host.is_empty() {
        value["url"] = json!(format!(
            "http://{host}:{}{}",
            instance.port, instance.url_path
        ));
    }
    Ok(value)
}

fn list(
    g: &mut Gateway,
    request: &Request,
    call: &Call,
    project: &AppProject,
    node: &str,
    actor: &lifecycle::LocalAccount,
    offline: bool,
) -> Result<Reply, Failure> {
    let (source, config) = if offline {
        ("snapshot", apps_config::stored_config(g.db, &project.key)?)
    } else {
        project.config(g.db)?
    };
    let mut apps = BTreeMap::new();
    for (name, spec) in &config.apps {
        let mut row = serde_json::to_value(spec).map_err(|_| UNAVAILABLE)?;
        row["name"] = json!(name);
        row["instances"] = json!([]);
        apps.insert(name.clone(), row);
    }
    let host = if offline {
        String::new()
    } else {
        app_host(g, request, call)
    };
    for mut instance in instances(g.db, &project.key, node, &actor.incarnation)? {
        if !instance.active() && !config.apps.contains_key(&instance.name) {
            continue;
        }
        if offline {
            instance.run_id.clear();
        }
        let mut copy = instance_view(&instance, &host)?;
        let branch = (!offline)
            .then(|| checkout::git(&instance.directory, &["rev-parse", "--abbrev-ref", "HEAD"]))
            .flatten()
            .filter(|s| !matches!(s.trim(), "" | "HEAD"));
        copy["branch"] = json!(branch
            .as_deref()
            .map(str::trim)
            .or_else(|| instance.directory.file_name().and_then(|n| n.to_str()))
            .unwrap_or_default());
        let row = apps
            .entry(instance.name.clone())
            .or_insert_with(|| json!({"name": instance.name, "instances": []}));
        if instance.directory == project.checkout {
            copy["own"] = json!(true);
            row["instance"] = copy.clone();
        }
        row["instances"].as_array_mut().unwrap().push(copy);
    }
    let bindings = vault::bindings(g.db, project, &actor.incarnation)?;
    let env: Vec<_> = config
        .env
        .iter()
        .map(|(name, entry)| {
            let mut view =
                json!({"name":name,"secret":entry.secret,"optional":entry.optional,"bound":false});
            if entry.secret {
                let id = bindings.get(name).map(String::as_str).unwrap_or_default();
                view["bound"] = json!(vault::value(g, &actor.email, id, name).is_some());
            } else if !matches!(call.caller, Caller::Mcp)
                && call.peer.as_ref().is_none_or(|peer| peer.agent.is_empty())
            {
                if let Some(value) = &entry.value {
                    view["value"] = json!(value);
                }
            }
            view
        })
        .collect();
    super::json(
        json!({"project_key":project.key,"source":source,"apps":apps.into_values().collect::<Vec<_>>(),"env":env}),
    )
}

pub(in crate::gateway) fn offline_apps(
    g: &mut Gateway,
    request: &Request,
    call: &Call,
    node: &str,
) -> Option<Reply> {
    if request.method() != &Method::Get
        || call.route.pattern != "GET /api/projects/apps"
        || matches!(call.caller, Caller::Mcp)
        || mesh::enrolled(g.db, node) != Ok(true)
    {
        return None;
    }
    let result = (|| {
        let actor = owner(g, call)?;
        let directory = call
            .arg("directory")
            .filter(|dir| !dir.is_empty())
            .ok_or(UNAVAILABLE_APP)?;
        let key = scalar(g.db, b"SELECT project_key FROM app_instances WHERE node_id=?1 AND directory=?2 AND account_id=?3 UNION ALL SELECT project_key FROM (SELECT project_key FROM sessions WHERE node_id=?1 AND directory=?2 AND project_key<>'' ORDER BY last_used DESC LIMIT 1) LIMIT 1", &[&text_param(node), &text_param(directory), &text_param(&actor.incarnation)])?.filter(|key| !key.is_empty()).ok_or(UNAVAILABLE_APP)?;
        let project = AppProject {
            key,
            checkout: directory.into(),
            ..Default::default()
        };
        list(g, request, call, &project, node, &actor, true)
            .map(|reply| add(reply, "Cache-Control", "no-store"))
    })();
    match result {
        Ok(reply) => Some(reply),
        Err((status, message)) => {
            if status >= 500 {
                record_failure(g, message);
            }
            None
        }
    }
}

fn failure(g: &Gateway, status: u16, message: &str) -> Result<Reply, Failure> {
    let context = g.logs.hook.current.borrow();
    let mut context = context.lock().unwrap();
    context.fail(message);
    Ok(super::json(json!({"error":message,"trace_id":context.trace_id}))?.with_status_code(status))
}

pub(in crate::gateway) fn apps(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    match handle(g, request, call) {
        Ok(reply) => Ok(reply),
        Err((status, message)) => failure(g, status, message),
    }
}

fn owner(g: &mut Gateway, call: &Call) -> Result<lifecycle::LocalAccount, Failure> {
    let actor = account(g.db, call).map_err(|_| (500, "Cannot verify app access"))?;
    if !actor.owner || actor.incarnation.is_empty() {
        return Err(UNAVAILABLE_APP);
    }
    Ok(actor)
}

fn find_instance(
    g: &mut Gateway,
    call: &Call,
    directory: &Path,
    name: &str,
    node: &str,
    owner: &str,
) -> Result<Option<Instance>, Failure> {
    let Some(instance) = instance(g.db, directory, name, node)
        .map_err(|_| (500, "Cannot read app instance"))?
        .filter(|a| a.account_id == owner)
    else {
        return Ok(None);
    };
    if call
        .arg("run_id")
        .is_some_and(|run| !run.is_empty() && run != instance.run_id)
    {
        return Err((409, "App run has been superseded"));
    }
    Ok(Some(instance))
}

fn never_started() -> Result<Reply, Failure> {
    super::json(json!({"state":"never_started"}))
}

pub(in crate::gateway) fn logs(g: &mut Gateway, request: Request, call: &Call) {
    let resolved = (|| {
        let owner = owner(g, call)?;
        let name = call.param("name")?;
        if !apps_config::valid_name(&name) {
            return Err((400, "Invalid name"));
        }
        let node = mesh::node_id(g.db).map_err(|_| (500, "Cannot read app node"))?;
        let path = call.arg("directory").unwrap_or_default();
        let directory = instance_checkout(path, &node)?;
        find_instance(g, call, &directory, &name, &node, &owner.incarnation)
    })();
    match resolved {
        Ok(Some(instance)) => worker::serve_logs(g, request, call, instance),
        Ok(None) => call.finish(request, never_started()),
        Err((code, message)) => call.finish(request, failure(g, code, message)),
    }
}

fn instance_checkout(directory: &str, node: &str) -> Result<PathBuf, Failure> {
    match AppProject::resolve(directory, node) {
        Ok(project) => Ok(project.checkout),
        Err(_) if Path::new(directory).is_absolute() => {
            Ok(Path::new(directory).components().collect())
        }
        Err(failure) => Err(failure),
    }
}

fn handle(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let actor = owner(g, call)?;
    let name = call
        .params
        .get("name")
        .map(|_| call.param("name"))
        .transpose()?
        .unwrap_or_default();
    let env = call.route.pattern.contains("/app-env/");
    if env && !apps_config::valid_env(&name)
        || !env && !name.is_empty() && !apps_config::valid_name(&name)
    {
        return Err((400, "Invalid name"));
    }
    let get = matches!(request.method(), Method::Get | Method::Head);
    let input = if get {
        Input {
            directory: call.arg("directory").unwrap_or_default().into(),
            ..Input::default()
        }
    } else {
        match read(request) {
            Ok(input) => input,
            Err((status, message)) => {
                record_failure(g, "invalid project app request");
                return Ok(error(status, message));
            }
        }
    };
    let node = mesh::node_id(g.db).map_err(|_| (500, "Cannot read app node"))?;
    let stop = call.route.pattern.ends_with("/stop");
    let instance_only = !name.is_empty() && (get || stop);
    if instance_only {
        let checkout = instance_checkout(&input.directory, &node)?;
        let Some(instance) = find_instance(g, call, &checkout, &name, &node, &actor.incarnation)?
        else {
            return never_started();
        };
        if stop {
            return worker::stop_route(g, &instance);
        }
        let mut result = instance_view(&instance, &app_host(g, request, call))?;
        if instance.state == "failed" {
            let ports = worker::listening_ports(g.archive.home, &instance.run_id);
            if !ports.is_empty() {
                result["listening_ports"] = json!(ports);
            }
        }
        return super::json(result);
    }
    let project = AppProject::resolve(&input.directory, &node)?;
    let restricted = matches!(call.caller, Caller::Mcp)
        || call
            .peer
            .as_ref()
            .is_some_and(|peer| !peer.browser || !peer.agent.is_empty());
    if restricted && !known_app_checkout(g, call, &project.checkout, &input.directory)? {
        return Err((404, "Checkout is not known on this machine"));
    }
    pack::promote::origin(g.db, g.archive.home, &project.checkout, &node, &project.key, || {
        checkout::raw_origin(&project.checkout)
    }).map_err(|_| (409, "Cannot update project identity"))?;
    if name.is_empty() {
        return list(g, request, call, &project, &node, &actor, false);
    }
    // Instance operations do not require a current manifest, while configuration and starts do.
    project.config(g.db)?;
    if call.route.pattern.ends_with("/start") {
        return worker::start(g, request, call, &project, &node, &actor, &name, &input);
    }
    if env && call.route.pattern.ends_with("/binding") {
        if matches!(call.caller, Caller::Mcp)
            || call
                .peer
                .as_ref()
                .is_some_and(|peer| !peer.agent.is_empty())
        {
            return Err((404, "Vault binding unavailable"));
        }
        return vault::bind(g, &project, &actor, &name, input.credential_id);
    }
    if env {
        let entry = serde_json::from_value::<Option<Entry>>(
            input.entry.ok_or((400, "Invalid environment entry"))?,
        )
        .map_err(|_| (400, "Invalid environment entry"))?;
        project.edit(g.db, g.archive.home, |config| match &entry {
            Some(entry) => {
                config.env.insert(name.clone(), entry.clone());
            }
            None => {
                config.env.remove(&name);
            }
        })?;
        config_changed(g, &project);
        let Some(entry) = entry else {
            return super::json(
                json!({"name":name,"secret":false,"optional":false,"bound":false,"removed":true}),
            );
        };
        let mut view =
            json!({"name":name,"secret":entry.secret,"optional":entry.optional,"bound":false});
        if entry.secret {
            let bindings = vault::bindings(g.db, &project, &actor.incarnation)
                .map_err(|_| (500, "Cannot read Vault binding"))?;
            let id = bindings.get(&name).map(String::as_str).unwrap_or_default();
            if vault::value(g, &actor.email, id, &name).is_some() {
                view["bound"] = json!(true);
                return super::json(view);
            }
            view["next"] = json!(format!("The owner adds an env connection providing {name} in Settings → Vault; it is used here automatically when it is the only one providing {name}, otherwise they bind one in the project Environment section."));
        }
        return super::json(view);
    }
    let spec =
        serde_json::from_value::<Option<Spec>>(input.app.ok_or((400, "Invalid app definition"))?)
            .map_err(|_| (400, "Invalid app definition"))?;
    if let Some(spec) = &spec {
        vault::git(g, &actor.email, &spec.git_identity)?;
    }
    project.edit(g.db, g.archive.home, |config| match &spec {
        Some(spec) => {
            config.apps.insert(name.clone(), spec.clone());
        }
        None => {
            config.apps.remove(&name);
        }
    })?;
    config_changed(g, &project);
    super::json(json!({"name":name,"saved":spec.is_some()}))
}

fn known_app_checkout(
    g: &mut Gateway,
    call: &Call,
    checkout: &Path,
    directory: &str,
) -> Result<bool, Failure> {
    if let Some(chat) = call
        .actor
        .as_ref()
        .map(|actor| actor.chat.as_str())
        .filter(|chat| !chat.is_empty())
    {
        if let Some(row) = saved_sessions::lookup(g.db, chat, false, "")? {
            if let Ok(from) = super::checkout::canonical(Path::new(&row.directory)) {
                if from == checkout
                    || super::checkout::definition(&from).0 == Some(checkout)
                    || super::checkout::common_dir(&from)
                        .is_some_and(|common| super::checkout::common_dir(checkout) == Some(common))
                {
                    return Ok(true);
                }
            }
        }
    }
    if recent_directory(g.db, checkout)? || recent_directory(g.db, Path::new(directory))? {
        return Ok(true);
    }
    let candidates = worktrees::trusted_workspaces(g.db, g.archive.home);
    let path = checkout.to_string_lossy();
    for root in candidates {
        if worktrees::git::inside_worktrees(&root, &path) {
            if let Ok(link) = worktrees::git::worktree_main(&root, &path) {
                if sessions::known_directory(g.db, &link.main) {
                    return Ok(true);
                }
            }
        }
    }
    let mut recent = Vec::new();
    bound_rows(g.db, DB_PREPARE, b"SELECT DISTINCT directory FROM (SELECT directory FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND hidden=0 AND transport<>'shell' AND directory<>'' ORDER BY last_used DESC LIMIT 100)", &[], 1, |row| {
        recent.push(db_string(row)?);
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    for directory in recent {
        let path = Path::new(&directory);
        if path.starts_with(checkout)
            && super::checkout::definition(path).0 == Some(checkout)
            && recent_directory(g.db, path)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn config_changed(g: &Gateway, project: &AppProject) {
    if project.manifest.is_some() {
        g.events.emit(events::Message {
            topic: "state".into(),
            node: String::new(),
            tables: Some(vec!["project_app_configs".into()]),
        });
    }
}

pub(in crate::gateway) fn stop_in(g: &mut Gateway, directory: &Path) -> Result<(), Failure> {
    let sql = format!(
        "{INSTANCE} WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND state IN ('preparing','starting','running','stopping')"
    );
    let mut list = Vec::<Instance>::new();
    bound_rows(g.db, DB_PREPARE, sql.as_bytes(), &[], 1, |row| {
        list.push(serde_json::from_str(&db_string(row)?).map_err(|_| "invalid app instance")?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    for run in list.iter().filter(|run| run.directory == directory) {
        worker::stop(g, run)?;
    }
    Ok(())
}
