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

fn fixture_logs(replay: &Replay, name: &str) -> DateTime<Utc> {
    let now: DateTime<Utc> = std::time::SystemTime::now().into();
    let at = DateTime::from_timestamp(now.timestamp() - 3 * 60, 0).unwrap();
    let redaction: Value = serde_json::from_slice(include_bytes!(
        "../../../../internal/obs/testdata/redaction.json"
    ))
    .unwrap();
    let mut lines = String::new();
    for (index, mut event) in recording::<Value>(name, "events.json")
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
    let at = fixture_logs(&replay, name);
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
