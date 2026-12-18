use super::{
    db::*,
    fs,
    http::{gateway_state, serve},
    recording, Deserialize, Replay,
};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::Value;

fn log_time(at: DateTime<Utc>, index: i64) -> String {
    if index == 0 {
        return at.to_rfc3339_opts(SecondsFormat::Secs, true);
    }
    let micros = format!("{index:06}");
    let at = at + TimeDelta::microseconds(index);
    format!(
        "{}.{}Z",
        at.format("%Y-%m-%dT%H:%M:%S"),
        micros.trim_end_matches('0')
    )
}

fn fixture_logs(replay: &Replay) -> DateTime<Utc> {
    let now: DateTime<Utc> = std::time::SystemTime::now().into();
    let at = DateTime::from_timestamp(now.timestamp() - 3 * 60, 0).unwrap();
    let redaction: Value = serde_json::from_slice(include_bytes!(
        "../../../../internal/obs/testdata/redaction.json"
    ))
    .unwrap();
    let mut lines = String::new();
    for (index, mut event) in recording::<Value>("TestRustLogsGoParity", "events.json")
        .into_iter()
        .enumerate()
    {
        event["ts"] = log_time(at, index as i64).into();
        event["attrs"]["payload"] = redaction["input"].clone();
        lines.push_str(&event.to_string());
        lines.push('\n');
    }
    let spool = replay.home.join("logs/spool");
    fs::create_dir_all(&spool).unwrap();
    fs::write(spool.join("fixture-1.ndjson"), lines).unwrap();
    at
}

fn normalize_log_times(at: DateTime<Utc>, output: &[u8]) -> Value {
    let mut result = String::from_utf8(output.to_vec()).unwrap();
    for index in 0..23 {
        let stamp = log_time(at, index);
        result = result.replace(&format!("\"{stamp}\""), &format!("\"AT+{index}\""));
    }
    serde_json::from_str(&result).unwrap()
}

fn replay_log_commands(select: &[&str]) {
    #[derive(Deserialize)]
    struct Step {
        args: Vec<String>,
        value: Value,
    }
    let name = "TestRustLogsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = gateway_state(&replay, &library, "source");
    let at = fixture_logs(&replay);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, _) = serve(command);
    assert_eq!(db_value(&mut db, "SELECT json_array((SELECT sum(count) FROM issue_counts WHERE node_id='source'),(SELECT sum(count) FROM issue_log_cursors WHERE node_id='source'))"), serde_json::json!([22,22]));
    let cases: Vec<_> = recording::<Step>(name, "commands.json")
        .into_iter()
        .filter(|step| select.contains(&step.args[2].as_str()))
        .collect();
    assert_eq!(cases.len(), select.len());
    for step in cases {
        let output = replay.command().args(&step.args).output().unwrap();
        assert!(
            output.status.success(),
            "{:?}: {}",
            step.args,
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            normalize_log_times(at, &output.stdout),
            step.value,
            "{:?}",
            step.args
        );
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_logs_issues() {
    replay_log_commands(&["issues", "show"]);
}

#[test]
fn recorded_logs_events() {
    replay_log_commands(&["trace", "query"]);
}

#[test]
fn recorded_logs_routes() {
    use super::{fixture, http::HttpObservation};
    #[derive(Deserialize)]
    struct Step {
        method: String,
        path: String,
        #[serde(default)]
        input: String,
        status: u16,
        value: Value,
    }
    #[derive(Deserialize)]
    struct Routes {
        fingerprint: String,
        steps: Vec<Step>,
    }
    let name = "TestRustLogsRoutesGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let use_case: Routes =
        serde_json::from_slice(&fs::read(fixture(name).join("routes.json")).unwrap()).unwrap();
    assert!(!use_case.steps.is_empty());
    drop(gateway_state(&replay, &library, "source"));
    let at = fixture_logs(&replay);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, address) = serve(command);
    let mut cursor = String::new();
    for (index, step) in use_case.steps.into_iter().enumerate() {
        let trace = format!("{:032x}", index + 1);
        let path = step.path.replace("$CURSOR", &cursor);
        let label = format!("{} {path}", step.method);
        let reply = HttpObservation {
            method: step.method,
            path,
            request: [
                ("Origin".into(), "$ORIGIN".into()),
                ("Cookie".into(), "agentpack_session=owner".into()),
                ("Content-Type".into(), "application/json".into()),
                (
                    "traceparent".into(),
                    format!("00-{trace}-0123456789abcdef-01"),
                ),
            ]
            .into(),
            input: step.input,
            ..Default::default()
        }
        .request(address);
        assert_eq!(reply.status, step.status, "{label}");
        assert_eq!(reply.header("X-Agentpack-Trace"), trace, "{label}");
        let Ok(raw) = serde_json::from_slice::<Value>(&reply.body) else {
            assert_eq!(
                String::from_utf8(reply.body).unwrap(),
                step.value.as_str().unwrap(),
                "{label}"
            );
            continue;
        };
        let mut value = if step.path == "/api/logs/issues" {
            raw.as_array()
                .unwrap()
                .iter()
                .find(|row| row["fingerprint"] == use_case.fingerprint)
                .unwrap()
                .clone()
        } else {
            raw
        };
        if let Some(item) = value.as_object_mut() {
            item.remove("resolved_at");
            if let Some(next) = item.get_mut("next_cursor") {
                if let Some(s) = next.as_str().filter(|s| !s.is_empty()) {
                    cursor = s.to_owned();
                    *next = "$CURSOR".into();
                }
            }
        }
        assert_eq!(
            normalize_log_times(at, value.to_string().as_bytes()),
            step.value,
            "{label}"
        );
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_logs_changes() {
    use super::fixture;
    #[derive(Deserialize)]
    struct Mutation {
        args: Vec<String>,
        status: String,
    }
    #[derive(Deserialize)]
    struct Changes {
        fingerprint: String,
        mutations: Vec<Mutation>,
        bundle: std::collections::BTreeMap<String, Vec<Value>>,
    }
    let name = "TestRustLogsChangeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let changes: Changes =
        serde_json::from_slice(&fs::read(fixture(name).join("changes.json")).unwrap()).unwrap();
    assert!(changes
        .fingerprint
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit()));
    let mut db = gateway_state(&replay, &library, "source");
    let at = fixture_logs(&replay);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, _) = serve(command);
    let run = |mut command: super::Command| {
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{command:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for mutation in changes.mutations {
        let mut command = replay.command();
        command
            .args(mutation.args)
            .env("USER", "parity-operator")
            .env("USERNAME", "parity-operator");
        run(command);
        let stored = db_value(
            &mut db,
            &format!(
                "SELECT json_quote(status) FROM issues WHERE fingerprint='{}'",
                changes.fingerprint
            ),
        );
        assert_eq!(stored, mutation.status);
    }
    let destination = replay.root().join("bundle");
    let mut command = replay.command();
    command
        .args(["logs", "--json", "bundle", &changes.fingerprint, "-o"])
        .arg(&destination);
    run(command);
    for name in ["issue.json", "versions.json", "rows.json", "traces.ndjson"] {
        let data = fs::read_to_string(destination.join(name)).unwrap();
        assert!(!data.is_empty() && !data.contains("opaque") && !data.contains("/path/name"));
        let actual: Vec<Value> = serde_json::Deserializer::from_str(&data)
            .into_iter::<Value>()
            .map(|item| {
                let mut item = item.unwrap();
                if let Some(at) = item
                    .as_object_mut()
                    .and_then(|obj| obj.get_mut("resolved_at"))
                {
                    DateTime::parse_from_rfc3339(at.as_str().unwrap()).unwrap();
                    *at = "$RESOLVED_AT".into();
                }
                normalize_log_times(at, item.to_string().as_bytes())
            })
            .collect();
        assert_eq!(actual, changes.bundle[name], "{name}");
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_logs_shutdown_profile() {
    use super::{fixture, http::HttpObservation, Duration};
    use serde_json::json;

    let name = "TestRustLogsProfileGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let expected: Value =
        serde_json::from_slice(&fs::read(fixture(name).join("profile.json")).unwrap()).unwrap();
    drop(gateway_state(&replay, &library, "profile"));
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (mut gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let secret = node["secret"].as_str().unwrap();
    for path in expected["paths"].as_array().unwrap() {
        let path = path.as_str().unwrap();
        let reply = HttpObservation {
            method: "GET".into(),
            path: path.into(),
            request: [("Authorization".into(), format!("Bearer {secret}"))].into(),
            ..Default::default()
        }
        .request(address);
        assert_eq!(reply.status, 200, "{path}");
        let value: Value = serde_json::from_slice(&reply.body).unwrap();
        if path.contains("pprof") {
            assert!(value["routes"]["GET /api/debug/timings"]["requests"]
                .as_u64()
                .is_some_and(|count| count > 0));
        }
    }
    let trace = "0123456789abcdef0123456789abcdef";
    let stop = HttpObservation {
        method: "POST".into(),
        path: "/api/node/stop".into(),
        request: [
            ("Origin".into(), "$ORIGIN".into()),
            ("Cookie".into(), "agentpack_session=owner".into()),
            (
                "traceparent".into(),
                format!("00-{trace}-0123456789abcdef-01"),
            ),
        ]
        .into(),
        ..Default::default()
    }
    .request(address);
    assert_eq!(
        stop.status,
        expected["trace"]["status"].as_u64().unwrap() as u16
    );
    assert_eq!(stop.header("X-Agentpack-Trace"), trace);
    assert_eq!(
        serde_json::from_slice::<Value>(&stop.body).unwrap(),
        expected["stop_body"]
    );
    assert!(gateway.wait_for_exit(Duration::from_secs(1)).success());
    let output = replay
        .command()
        .args(["logs", "--json", "trace", trace])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    let [event] = events.as_slice() else {
        panic!("expected one shutdown trace event, got {events:?}");
    };
    assert_eq!(event["trace_id"], trace);
    assert_eq!(event["attrs"]["response_bytes"], stop.body.len());
    assert_eq!(
        json!({
            "name": event["name"],
            "kind": event["kind"],
            "status": event["status"],
            "node_id": event["node_id"],
            "response_bytes": event["attrs"]["response_bytes"],
        }),
        expected["trace"]
    );
    replay.check_budget(name);
}
