// The project app tools (app_tools.go): list, define, start, stop and read an app of a checkout, and
// set its environment, through the gateway's project app routes. A chat's agent works in its own
// checkout unless the person turned on commands outside it.
use super::*;
use crate::gateway::projects::checkout;
use serde_json::json;

const APPS: &str = "/api/projects/apps";
const START_WAIT: Duration = Duration::from_secs(120);

pub(super) fn call(ctx: &Ctx, name: &str, mut input: Value) -> Result<Value, String> {
    if !ctx.actor.owner {
        return Err("Project apps unavailable".into());
    }
    let result = run(ctx, name, &mut input);
    if result.is_err() {
        let _ = ctx.gateway(|g| g.logs.hook.fail_msg("project app tool failed"));
    }
    result
}

fn run(ctx: &Ctx, name: &str, input: &mut Value) -> Result<Value, String> {
    target(ctx, input)?;
    let field = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
    let (node, directory) = (field("node"), field("directory"));
    let base = format!("{APPS}/{}", tools::segment(&field("name")));
    let mut body = json!({"directory": directory});
    let query = |extra: &[(&str, String)]| {
        let mut pairs = vec![("directory", directory.clone())];
        pairs.extend(extra.iter().cloned());
        pairs.sort_by_key(|(k, _)| *k);
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", tools::query(v)))
            .collect::<Vec<_>>()
            .join("&")
    };
    let send =
        |method: Method, path: String, body: Option<&Value>| -> Result<Value, (u16, String)> {
            let data = body.map_or(Vec::new(), |b| b.to_string().into_bytes());
            let answer = ctx.api(method, &tools::on_node(&path, &node), data)?;
            serde_json::from_slice(&answer)
                .map_err(|e| (502, format!("unexpected gateway answer: {e}")))
        };
    match name {
        "list_apps" => {
            let mut out =
                send(Method::Get, format!("{APPS}?{}", query(&[])), None).map_err(|e| e.1)?;
            for entry in out["env"].as_array_mut().into_iter().flatten() {
                entry.as_object_mut().map(|e| e.remove("value"));
            }
            Ok(out)
        }
        "define_app" => {
            body["app"] = input.get("app").cloned().unwrap_or(Value::Null);
            send(Method::Put, base, Some(&body)).map_err(|e| e.1)
        }
        "set_project_env" => {
            body["entry"] = input.get("entry").cloned().unwrap_or(Value::Null);
            send(
                Method::Put,
                format!("/api/projects/app-env/{}", tools::segment(&field("name"))),
                Some(&body),
            )
            .map_err(|e| e.1)
        }
        "stop_app" => send(Method::Post, format!("{base}/stop"), Some(&body)).map_err(|e| e.1),
        "read_app_logs" => {
            let max = input["max_bytes"]
                .as_i64()
                .filter(|m| *m != 0)
                .unwrap_or(8192);
            send(
                Method::Get,
                format!("{base}/logs?{}", query(&[("max_bytes", max.to_string())])),
                None,
            )
            .map_err(|e| e.1)
        }
        "start_app" => {
            body["restart"] = (input["restart"] == true).into();
            body["request_id"] = field("request_id").into();
            let mut app = match send(Method::Post, format!("{base}/start"), Some(&body)) {
                Ok(app) => app,
                // A start that failed at once answers 409 with its run, which reports the failure below.
                Err((409, text)) => match serde_json::from_str::<Value>(&text) {
                    Ok(app)
                        if app["state"] == "failed"
                            && app["run_id"].as_str().is_some_and(|r| !r.is_empty()) =>
                    {
                        app
                    }
                    _ => return Err(text),
                },
                Err((_, text)) => return Err(text),
            };
            let run = query(&[(
                "run_id",
                app["run_id"].as_str().unwrap_or_default().to_owned(),
            )]);
            let deadline = std::time::Instant::now() + START_WAIT;
            while matches!(
                app["state"].as_str(),
                Some("preparing" | "starting" | "stopping")
            ) {
                if std::time::Instant::now() >= deadline {
                    return Ok(start_result(
                        &json!({"run_id": app["run_id"], "state": "starting", "directory": app["directory"]}),
                    ));
                }
                // shortcut: polls each second; Go also wakes on gateway events for a local app.
                std::thread::sleep(Duration::from_secs(1));
                app = send(Method::Get, format!("{base}/instance?{run}"), None).map_err(|e| e.1)?;
            }
            if app["state"] == "failed" {
                if let Ok(tail) = send(Method::Get, format!("{base}/logs?{run}"), None) {
                    app["log_tail"] = tail["text"].clone();
                    app["truncated"] = (tail["truncated"] == true).into();
                }
                if app["listening_ports"].is_null() {
                    app["listening_ports"] = json!([]);
                }
            }
            Ok(start_result(&app))
        }
        _ => Err("Unknown app tool".into()),
    }
}

// appStartResult: the fields start_app reports, empty ones left out.
fn start_result(app: &Value) -> Value {
    let mut out = json!({"state": app["state"].as_str().unwrap_or_default()});
    for key in [
        "directory",
        "run_id",
        "url",
        "error_code",
        "trace_id",
        "log_tail",
    ] {
        if app[key].as_str().is_some_and(|v| !v.is_empty()) {
            out[key] = app[key].clone();
        }
    }
    for key in ["exit_code", "truncated", "listening_ports"] {
        if !app[key].is_null() {
            out[key] = app[key].clone();
        }
    }
    out
}

// appTarget: a person names the checkout; a chat's agent works in its own unless allowed outside.
fn target(ctx: &Ctx, input: &mut Value) -> Result<(), String> {
    if ctx.actor.chat.is_empty() {
        if input["directory"].as_str().is_none_or(str::is_empty) {
            return Err("Supply the checkout directory".into());
        }
        return Ok(());
    }
    let chat = tools::stored(ctx, &ctx.actor.chat)
        .ok()
        .flatten()
        .ok_or("Chat checkout unavailable")?;
    let local = ctx
        .gateway(|g| mesh::node_id(g.db).ok())
        .ok()
        .flatten()
        .ok_or("Chat machine unavailable")?;
    let node = input["node"].as_str().unwrap_or_default().to_owned();
    let remote = !node.is_empty() && node != local;
    let own = chat["directory"].as_str().unwrap_or_default().to_owned();
    if input["directory"].as_str().is_none_or(str::is_empty) {
        if remote {
            return Err("Supply the checkout directory on the selected machine".into());
        }
        input["directory"] = own.clone().into();
    }
    if !remote {
        input["node"] = "".into();
        let wanted = std::path::PathBuf::from(input["directory"].as_str().unwrap_or_default());
        let target = checkout::canonical(&wanted).map_err(|_| "Checkout unavailable")?;
        let from = checkout::canonical(std::path::Path::new(&own)).unwrap_or_default();
        let (target_checkout, from_checkout) = (
            checkout::definition(&target).0,
            checkout::definition(&from).0,
        );
        if target == from || target_checkout.is_some() && target_checkout == from_checkout {
            return Ok(());
        }
        let key = checkout::key(&from, &local);
        if key.is_some() && key == checkout::key(&target, &local) {
            return Ok(());
        }
    }
    let defaults = ctx
        .gateway(|g| defaults(g.db).ok())
        .ok()
        .flatten()
        .ok_or("Remote command policy unavailable")?;
    let remote_commands = serde_json::from_str::<Value>(&defaults)
        .ok()
        .is_some_and(|d| d["remote_commands"] == true);
    if !remote_commands {
        return Err("Commands outside the chat checkout are off".into());
    }
    Ok(())
}
