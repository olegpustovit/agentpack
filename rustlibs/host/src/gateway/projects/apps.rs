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
    if call.peer.is_none()
        && (host.is_empty() || host == g.host || host == "localhost")
        && !request.secure
    {
        return "localhost".into();
    }
    let Some(ip) = g
        .mesh
        .snapshot()
        .ok()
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
) -> Result<Reply, Failure> {
    let (source, config) = project.config(g.db)?;
    let mut apps = BTreeMap::new();
    for (name, spec) in &config.apps {
        let mut row = serde_json::to_value(spec).map_err(|_| UNAVAILABLE)?;
        row["name"] = json!(name);
        row["instances"] = json!([]);
        apps.insert(name.clone(), row);
    }
    let host = app_host(g, request, call);
    for instance in instances(g.db, &project.key, node, &actor.incarnation)? {
        let mut copy = instance_view(&instance, &host)?;
        let branch = checkout::git(&instance.directory, &["rev-parse", "--abbrev-ref", "HEAD"])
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
        return super::json(instance_view(&instance, &app_host(g, request, call))?);
    }
    let project = AppProject::resolve(&input.directory, &node)?;
    let restricted = matches!(call.caller, Caller::Mcp)
        || call
            .peer
            .as_ref()
            .is_some_and(|peer| !peer.browser || !peer.agent.is_empty());
    if restricted
        && !recent_directory(g.db, &project.checkout)?
        && !recent_directory(g.db, Path::new(&input.directory))?
    {
        return Err((404, "Checkout is not known on this machine"));
    }
    if name.is_empty() {
        return list(g, request, call, &project, &node, &actor);
    }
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
    super::json(json!({"name":name,"saved":spec.is_some()}))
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
    for run in list
        .iter()
        .filter(|run| run.directory == directory)
    {
        worker::stop(g, run)?;
    }
    Ok(())
}
