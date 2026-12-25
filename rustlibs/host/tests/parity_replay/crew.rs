use super::{
    db::*,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    recording, Deserialize, Duration, Replay, Write,
};
use base64::prelude::*;

#[path = "crew_build.rs"]
mod build;
#[path = "crew_tell_wake.rs"]
mod tell_wake;
#[path = "crew_turn.rs"]
mod turn;

#[path = "crew_archive.rs"]
mod archive;
#[cfg(unix)]
#[path = "crew_tools.rs"]
mod tools;

#[derive(Deserialize)]
struct CrewSeed {
    node: String,
    sql: Vec<String>,
    #[serde(default)]
    normalize: Vec<String>,
    #[serde(default)]
    libraries: Vec<String>,
    #[serde(default)]
    state: Vec<CrewState>,
    #[serde(default)]
    startup: bool,
    #[serde(default)]
    tools: Option<String>,
    #[serde(default)]
    preview: bool,
}
#[derive(Deserialize)]
struct CrewState {
    query: String,
    want: serde_json::Value,
    #[serde(default)]
    after_http: usize,
}

fn replay_crew(name: &str, steps: Option<std::ops::Range<usize>>) {
    let resolve_query = |query: &str, ids: &std::collections::BTreeMap<String, String>| {
        let mut query = query.to_owned();
        for (id, alias) in ids {
            query = query.replace(&format!("'{alias}'"), &format!("'{id}'"));
        }
        query
    };
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let seed: CrewSeed =
        serde_json::from_slice(&fs::read(fixture(name).join("crew.json")).unwrap()).unwrap();
    assert!(seed
        .node
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    for dependency in &seed.libraries {
        if replay.pin(dependency).is_none() {
            return;
        }
    }
    let mut writer = gateway_state(&replay, &library, &seed.node);
    for query in &seed.sql {
        sql(&mut writer, query);
    }
    let tools_token = if let Some(session) = seed.tools {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        assert!(
            session.starts_with("session-")
                && session
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        let token = format!("{session}.fixture-secret");
        let directory = replay.home.join("network/sessions").join(session);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)
            .unwrap();
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(directory.join("tools.token"))
            .unwrap()
            .write_all(token.as_bytes())
            .unwrap();
        token
    } else {
        String::new()
    };
    let mut command = replay.command();
    if seed.preview {
        command.arg("serve-browser");
    } else {
        command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    }
    command.env("AGENTPACK_TEST_CREW_POLL", "50ms");
    let peer = (name == tell_wake::SCENARIO).then(|| tell_wake::Peer::start(&mut command));
    let (server, address) = serve(command);
    let node: serde_json::Value = if seed.preview {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap()
    };
    let random_id = regex::Regex::new(r"\b[A-Z2-7]{26}\b").unwrap();
    let clock = regex::Regex::new(
        r#""(at|created_at|retired_at|expires_at|last_slot|started_at|ended_at)":("[^"]*"|\d+)"#,
    )
    .unwrap();
    let run_status = regex::Regex::new(r#""status":"(queued|running|failed)""#).unwrap();
    let run_times = regex::Regex::new(r#","(started_at|ended_at)":"AT""#).unwrap();
    let memory_times = regex::Regex::new(r#""(valid_from|valid_to|recorded_at)":"[^"]*""#).unwrap();
    let wake_due = regex::Regex::new(r#""next_due":"[^"]*""#).unwrap();
    let due = chrono::DateTime::from_timestamp(
        (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 2 * 24 * 3600) as i64,
        0,
    )
    .unwrap()
    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let synthetic_token = ["ghp_", "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7"].concat();
    let hex_token: String = synthetic_token
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut ids = std::collections::BTreeMap::<String, String>::new();
    let observations = if seed.startup {
        assert!(!seed.state.is_empty());
        Vec::new()
    } else {
        recording::<HttpObservation>(name, "http.json")
    };
    assert!(seed
        .state
        .iter()
        .all(|step| step.after_http <= observations.len()));
    let steps = steps.unwrap_or(0..observations.len());
    assert!(steps.end <= observations.len());
    for (index, observation) in observations
        .into_iter()
        .skip(steps.start)
        .take(steps.len())
        .map(Some)
        .chain([None])
        .enumerate()
    {
        let index = index + steps.start;
        if index > steps.start {
            for step in seed.state.iter().filter(|step| step.after_http == index) {
                let query = resolve_query(&step.query, &ids);
                assert_eq!(db_value(&mut writer, &query), step.want, "{query}");
            }
        }
        let Some(mut observation) = observation else {
            break;
        };

        // Rewrite aliases as whole path segments so id-1 never replaces part of id-10.
        let (base, query) = observation
            .path
            .split_once('?')
            .unwrap_or((&observation.path, ""));
        let mut path = base
            .split('/')
            .map(|segment| {
                ids.iter()
                    .find(|(_, alias)| alias.as_str() == segment)
                    .map_or(segment, |(id, _)| id.as_str())
            })
            .collect::<Vec<_>>()
            .join("/");
        if !query.is_empty() {
            path.push('?');
            path.push_str(query);
        }
        observation.path = path;
        if observation.input.contains("$OVERSIZE_TITLE") {
            observation.input = observation
                .input
                .replace("$OVERSIZE_TITLE", &"x".repeat(128 << 10));
        }
        observation.input = observation
            .input
            .replace("$WAKE_DUE", &due)
            .replace("$TEST_TOKEN_HEX", &hex_token)
            .replace("$TEST_TOKEN", &synthetic_token);
        for header in observation.request.values_mut() {
            if header.contains("$NODE_TOKEN") {
                *header = header.replace("$NODE_TOKEN", node["secret"].as_str().unwrap());
            }
            *header = header.replace("$TOOLS_TOKEN", &tools_token);
        }
        if !observation.before_sql.is_empty() {
            sql(&mut writer, &observation.before_sql);
        }
        if let Some(peer) = &peer {
            if observation.path == "/api/crew/wakes/retry/run" {
                peer.reconnect();
            }
        }
        let label = format!("{} {}", observation.method, observation.path);
        if !observation.race_statuses.is_empty() {
            let mut statuses = std::thread::scope(|scope| {
                (0..observation.race_statuses.len())
                    .map(|_| scope.spawn(|| observation.request(address).status))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|handle| handle.join().unwrap())
                    .collect::<Vec<_>>()
            });
            statuses.sort_unstable();
            assert_eq!(statuses, observation.race_statuses, "{label}");
            continue;
        }
        let reply = observation.request(address);
        if observation.method == "POST" && observation.path.ends_with("/agents") {
            // Agents are listed by creation millisecond; two in one would list in random order.
            std::thread::sleep(Duration::from_millis(2));
        }
        if observation.denied {
            assert!(
                reply.status >= 400 && reply.header("ETag").is_empty(),
                "{label}"
            );
            assert!(
                !String::from_utf8(reply.body)
                    .unwrap()
                    .contains(r#""threads""#),
                "{label}"
            );
            continue;
        }
        assert_eq!(reply.status, observation.status, "{label}");
        if observation.headers.len() == 3 {
            let fields = ["Content-Type", "ETag", "Cache-Control"];
            assert_eq!(
                fields.map(|field| reply.header(field)).as_slice(),
                observation.headers,
                "{label}"
            );
            assert_eq!(
                Some(vec![String::from_utf8(reply.body).unwrap()]),
                observation.body,
                "{label}"
            );
            continue;
        }
        let fields = ["Content-Type", "Cache-Control"];
        assert_eq!(
            fields[..observation.headers.len()]
                .iter()
                .map(|field| reply.header(field))
                .collect::<Vec<_>>(),
            observation.headers,
            "{label}"
        );
        if !observation.body_b64.is_empty() {
            assert_eq!(
                BASE64_STANDARD.encode(reply.body),
                observation.body_b64,
                "{label}"
            );
            continue;
        }
        let body = String::from_utf8(reply.body)
            .unwrap()
            .replace(replay.home.to_str().unwrap(), "HOME")
            .replace(&due, "$WAKE_DUE");
        let body = random_id.replace_all(&body, |matches: &regex::Captures<'_>| {
            let next = ids.len() + 1;
            ids.entry(matches[0].to_owned())
                .or_insert_with(|| format!("id-{next}"))
                .clone()
        });
        let mut body = clock.replace_all(&body, r#""$1":"AT""#).into_owned();
        for normalization in &seed.normalize {
            match normalization.as_str() {
                "run-status" => {
                    let statuses = run_status.replace_all(&body, r#""status":"RUN""#);
                    body = run_times.replace_all(&statuses, "").into_owned();
                }
                "memory-json" => {
                    body = memory_times.replace_all(&body, r#""$1":"AT""#).into_owned();
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) {
                        body = value.to_string();
                    }
                }
                "tell-result" if observation.path == "/mcp" => {
                    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let result = &value["result"];
                    assert_eq!(result["content"].as_array().unwrap().len(), 1, "{label}");
                    let text = result["content"][0]["text"].as_str().unwrap();
                    let text = serde_json::from_str::<serde_json::Value>(text)
                        .unwrap_or_else(|_| text.into());
                    body = serde_json::json!({"error": result["isError"].as_bool().unwrap_or(false), "text": text}).to_string();
                }
                "tell-result" => {}
                "wake-due" => {
                    if body.contains(r#""kind":"ci""#) || body.contains(r#""kind":"daily""#) {
                        body = wake_due
                            .replace_all(&body, r#""next_due":"AT""#)
                            .into_owned();
                    }
                }
                name => panic!("unknown response normalization {name}"),
            }
        }
        assert_eq!(Some(vec![body]), observation.body, "{label}");
    }
    if !seed.state.is_empty() {
        let mut reader = open_db(&library, &replay.home.join("state.db"));
        for step in seed.state.into_iter().filter(|step| step.after_http == 0) {
            let query = resolve_query(&step.query, &ids);
            loop {
                let got = db_value(&mut reader, &query);
                if got == step.want {
                    break;
                }
                if (!seed.startup && peer.is_none())
                    || replay.started.elapsed() >= Duration::from_millis(1700)
                {
                    if seed.startup {
                        eprintln!("startup state: {}", db_value(&mut reader, "SELECT json_array((SELECT node_id FROM local_node),(SELECT json_group_array(json_array(id,json(runtime))) FROM crew_wakes),(SELECT json_group_array(node_id) FROM registry_peers),(SELECT json_group_array(title) FROM issues))"));
                    }
                    assert_eq!(got, step.want, "{query}");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    drop(server);
    if let Some(peer) = peer {
        peer.finish();
    }
    replay.check_budget(name);
}

#[test]
fn recorded_crew_agents() {
    replay_crew("TestRustCrewAgentsGoParity", None);
}

#[test]
fn recorded_crew_answer() {
    replay_crew("TestRustCrewAnswerGoParity", None);
}

#[test]
fn recorded_crew_post_rejections() {
    replay_crew("TestRustCrewPostGoParity", Some(0..5));
}

#[test]
fn recorded_crew_post() {
    replay_crew("TestRustCrewPostGoParity", Some(5..13));
}

#[test]
fn recorded_crew_thread_write_rejections() {
    replay_crew("TestRustCrewThreadWritesGoParity", Some(0..16));
}

#[test]
fn recorded_crew_thread_writes() {
    replay_crew("TestRustCrewThreadWritesGoParity", Some(16..25));
}

#[test]
fn recorded_crew_memories() {
    replay_crew("TestRustCrewMemoriesGoParity", None);
}

#[test]
fn recorded_crew_wakes() {
    replay_crew("TestRustCrewWakesGoParity", None);
}

#[test]
fn recorded_crew_wake_schedule() {
    replay_crew("TestRustCrewWakeScheduleGoParity", None);
}

#[test]
fn recorded_crew_relay() {
    replay_crew("TestRustCrewRelayGoParity", None);
}

#[test]
fn recorded_crew_tell() {
    replay_crew("TestRustCrewTellGoParity", None);
}

#[test]
fn recorded_crew_threads() {
    replay_crew("TestRustCrewThreadsGoParity", None);
}

#[test]
fn recorded_crew_ci_wake() {
    use serde_json::Value;
    use tiny_http::{Response, Server};

    #[derive(Deserialize)]
    struct Check {
        path: String,
        response: Value,
    }
    #[derive(Deserialize)]
    struct Ci {
        sql: Vec<String>,
        query: String,
        update: String,
        checks: [Check; 2],
        states: [Value; 2],
    }
    let name = "TestRustCrewCIWakeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let test: Ci =
        serde_json::from_slice(&fs::read(fixture(name).join("ci.json")).unwrap()).unwrap();
    let token = "fixture-github-token";
    let mut writer = gateway_state(&replay, &library, "fixture-ci");
    for query in &test.sql {
        sql(&mut writer, &query.replace("$GITHUB_TOKEN", token));
    }
    let github = Server::http("127.0.0.1:0").unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env(
            "AGENTPACK_GITHUB_API_URL",
            format!("http://{}", github.server_addr()),
        );
    std::thread::scope(|scope| {
        let fake = scope.spawn(|| {
            for check in &test.checks {
                let request = github
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .expect("CI request");
                let normalize = |uri: &str| {
                    let (path, query) = uri.split_once('?').unwrap();
                    let query: std::collections::BTreeMap<_, _> =
                        url::form_urlencoded::parse(query.as_bytes())
                            .into_owned()
                            .collect();
                    (path.to_owned(), query)
                };
                assert_eq!(request.method(), &tiny_http::Method::Get);
                assert_eq!(normalize(request.url()), normalize(&check.path));
                assert!(request
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Authorization")
                        && header.value.as_str() == format!("Bearer {token}")));
                request
                    .respond(Response::from_string(check.response.to_string()))
                    .unwrap();
            }
        });
        let (gateway, address) = serve(command);
        let wait = |db: &mut super::libraries::Handle, expected: &Value| loop {
            let got = db_value(db, &test.query);
            if &got == expected {
                break;
            }
            assert!(
                replay.started.elapsed() < Duration::from_millis(1700),
                "CI state {got}, want {expected}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let node: Value =
            serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap())
                .unwrap();
        let node_token = node["secret"].as_str().unwrap();
        let visit = HttpObservation {
            method: "PATCH".into(),
            path: "/api/crew/wakes/ci".into(),
            request: [("Authorization".into(), format!("Bearer {node_token}"))].into(),
            ..Default::default()
        };
        // An invalid edit wakes the scheduler while leaving the stored schedule intact.
        assert_eq!(visit.request(address).status, 400);
        wait(&mut writer, &test.states[0]);
        sql(&mut writer, &test.update);
        assert_eq!(visit.request(address).status, 400);
        wait(&mut writer, &test.states[1]);
        fake.join().unwrap();
        drop(gateway);
    });
    replay.check_budget(name);
}
