use super::{fixture, fs, Deserialize, Replay, Sha256};
use crate::{
    db::{db_value, init_db, sql},
    http::{serve, HttpObservation},
};
use base64::prelude::*;
use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::Digest;
use std::{collections::BTreeMap, io::Write, os::unix::fs::OpenOptionsExt};

#[derive(Deserialize)]
struct Defaults {
    sql: Vec<String>,
    login_defaults: Vec<String>,
    archive_and_events: String,
    http: BTreeMap<String, Vec<HttpObservation>>,
}

#[derive(Deserialize)]
struct ConversationData {
    archive: String,
    events: BTreeMap<String, Vec<String>>,
}

const ARCHIVED: &str = "/api/sessions/conversation-archived/conversation";
const HEADERS: [&str; 7] = [
    "Content-Type",
    "ETag",
    "Cache-Control",
    "Set-Cookie",
    "Retry-After",
    "X-Agentpack-Truncated",
    "X-Agentpack-Archive-Main",
];

fn replay_defaults(group: &str) {
    let name = "TestRustAgentDefaultsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: Defaults =
        serde_json::from_slice(&fs::read(fixture(name).join("defaults.json")).unwrap()).unwrap();
    let mut db = init_db(&replay, &library);
    sql(&mut db, "INSERT INTO local_node(id,node_id) VALUES(1,'parity-node') ON CONFLICT(id) DO UPDATE SET node_id='parity-node'; INSERT INTO mesh_nodes(node_id,name) VALUES ('parity-node','fixture-host')");
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    sql(&mut db, "UPDATE auth_sessions SET created_at=(unixepoch()-1)*1000,expires_at=(unixepoch()+CASE email WHEN 'expired@example.com' THEN -3600 WHEN 'stale@example.com' THEN 3600 ELSE 2592000 END)*1000");
    let archive_path = replay.home.join("archive.db");
    let archive = if matches!(group, "paging" | "large" | "archive") {
        let zipped = BASE64_STANDARD.decode(recorded.archive_and_events).unwrap();
        let supplied: ConversationData =
            serde_json::from_reader(GzDecoder::new(zipped.as_slice())).unwrap();
        if group == "archive" {
            let archive = BASE64_STANDARD.decode(supplied.archive).unwrap();
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&archive_path)
                .unwrap()
                .write_all(&archive)
                .unwrap();
            Some(archive)
        } else {
            let cases = if group == "paging" {
                ["conversation-long", "conversation-corrupt"].as_slice()
            } else {
                [
                    "conversation-large",
                    "conversation-raw",
                    "conversation-oversize",
                ]
                .as_slice()
            };
            for id in cases {
                for query in &supplied.events[*id] {
                    sql(&mut db, query);
                }
            }
            None
        }
    } else {
        None
    };
    if group == "login" {
        for query in &recorded.login_defaults {
            sql(&mut db, query);
        }
    }
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("TS_SOCKET", replay.root().join("offline.sock"));
    let (gateway, address) = serve(command);
    let mut cookies = BTreeMap::<String, String>::new();
    for step in recorded.http.get_mut(group).unwrap() {
        if let Some(marker) = step.request.get_mut("Cookie") {
            if let Some(cookie) = cookies.get(marker) {
                *marker = cookie.clone();
            }
        }
        if group == "preferences" && step.status == 500 {
            sql(&mut db, "CREATE TRIGGER parity_reject_default BEFORE INSERT ON agent_defaults WHEN NEW.key='replace_subagents' BEGIN SELECT RAISE(ABORT,'fixture refusal'); END");
        }
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        let mut actual_headers = HEADERS.map(|field| reply.header(field).to_owned());
        if step.path == "/api/login" && step.status == 200 {
            let expected = &step.headers[3];
            let alias = expected.split(';').next().unwrap();
            let mut fields: Vec<&str> = actual_headers[3].split("; ").collect();
            let cookie = fields[0];
            let token = cookie.strip_prefix("agentpack_session=").unwrap();
            assert_eq!(token.len(), 64);
            assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert!(cookies.values().all(|value| value != cookie));
            cookies.insert(alias.into(), cookie.into());
            fields[0] = alias;
            for field in &mut fields {
                if let Some(expiry) = field.strip_prefix("Expires=") {
                    let expiry = chrono::DateTime::parse_from_rfc2822(expiry).unwrap();
                    assert!(
                        expiry
                            > chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
                                + chrono::TimeDelta::days(29)
                    );
                    *field = "Expires=$EXPIRES";
                }
            }
            actual_headers[3] = fields.join("; ");
        }
        if actual_headers[6] == "fixture-host" && step.headers[6] == "$HOSTNAME" {
            actual_headers[6] = "$HOSTNAME".into();
        }
        assert_eq!(
            actual_headers.as_slice(),
            step.headers,
            "{} {}",
            step.method,
            step.path
        );
        let expected = &step.body.as_ref().unwrap()[0];
        if expected.starts_with("$SHA256:") {
            let digest: String = Sha256::digest(&reply.body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(
                format!("$SHA256:{digest}:{}", reply.body.len()),
                *expected,
                "{}",
                step.path
            );
        } else if step.path == "/api/status" {
            let mut status: Value = serde_json::from_slice(&reply.body).unwrap();
            assert!(status["node_name"]
                .as_str()
                .is_some_and(|node| !node.is_empty()));
            status["node_name"] = serde_json::json!("$HOSTNAME");
            assert_eq!(status, serde_json::from_str::<Value>(expected).unwrap());
        } else {
            assert_eq!(
                String::from_utf8(reply.body).unwrap(),
                *expected,
                "{} {}",
                step.method,
                step.path
            );
        }
    }
    if group == "preferences" {
        let counts = db_value(&mut db, "SELECT json_array((SELECT count(DISTINCT batch) FROM sync_log WHERE \"table\"='agent_defaults'),(SELECT count(*) FROM agent_defaults WHERE key IN ('agentpack_tools','code_mode') AND value=0),(SELECT expires_at>(unixepoch()+2505600)*1000 FROM auth_sessions WHERE email='stale@example.com'))");
        assert_eq!(counts, serde_json::json!([1, 2, 1]));
    }
    if group == "login" {
        let revoked = db_value(
            &mut db,
            "SELECT json_quote(sessions_valid_after>0) FROM users WHERE email='owner@example.com'",
        );
        assert_eq!(revoked, 1);
    }
    if let Some(archive) = archive {
        let probe = HttpObservation {
            method: "GET".into(),
            path: ARCHIVED.into(),
            request: [("Cookie".into(), "agentpack_session=owner".into())].into(),
            ..Default::default()
        };
        for (apply, undo) in [
            ("UPDATE mesh_settings SET value='other' WHERE key='archive_node'", "UPDATE mesh_settings SET value='parity-node' WHERE key='archive_node'"),
            ("INSERT INTO conversation_events(session_id,seq,body) VALUES('conversation-archived',4,'{}')", "DELETE FROM conversation_events WHERE session_id='conversation-archived'"),
            (r#"INSERT INTO archive_edits(id,edit) VALUES ('pending','{"session":"conversation-archived"}')"#, "DELETE FROM archive_edits WHERE id='pending'"),
        ] {
            sql(&mut db, apply);
            let paused = probe.request(address);
            assert_eq!(paused.status, 503);
            assert_eq!(paused.body, b"archive unavailable\n");
            sql(&mut db, undo);
        }
        let renamed = archive_path.with_extension("fixture");
        fs::rename(&archive_path, &renamed).unwrap();
        let paused = probe.request(address);
        assert_eq!(paused.status, 503);
        assert_eq!(paused.header("X-Agentpack-Archive-Main"), "fixture-host");
        assert!(!archive_path.exists());
        fs::rename(renamed, &archive_path).unwrap();
        assert_eq!(probe.request(address).status, 200);
        assert_eq!(fs::read(archive_path).unwrap(), archive);
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_agent_defaults_history() {
    replay_defaults("history");
}
#[test]
fn recorded_agent_defaults_lookup() {
    replay_defaults("lookup");
}
#[test]
fn recorded_agent_defaults_paging() {
    replay_defaults("paging");
}
#[test]
fn recorded_agent_defaults_large_history() {
    replay_defaults("large");
}
#[test]
fn recorded_agent_defaults_archive() {
    replay_defaults("archive");
}
#[test]
fn recorded_agent_defaults_preferences() {
    replay_defaults("preferences");
}
#[test]
fn recorded_agent_defaults_login() {
    replay_defaults("login");
}
