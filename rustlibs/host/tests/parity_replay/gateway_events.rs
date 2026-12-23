use super::super::{Deserialize, Duration, Replay};
use super::{await_state, gateway_db, mesh, pin_home, recording, seed_mesh_owner, serve};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::mpsc;
use tiny_http::{Header, Response};

#[derive(Deserialize)]
struct Relay {
    request: String,
    input: Vec<Value>,
    observed: Vec<Value>,
    browser_status: u16,
}

#[test]
fn recorded_gateway_event_relay() {
    let name = "TestRustEventRelayGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let relay = recording::<Relay>(name, "relay.json").pop().unwrap();
    let (method, path) = relay.request.split_once(' ').unwrap();
    let request = (method.to_owned(), path.to_owned());
    let input = relay
        .input
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>();
    let (sent, received) = mpsc::channel();
    let (peer, remote) = mesh::FakeServer::tcp(move |incoming| {
        if incoming.url() != request.1 {
            return mesh::discovery(incoming);
        }
        assert_eq!(incoming.method().as_str(), request.0);
        for header in incoming.headers() {
            for private in ["Cookie", "Origin", "Authorization"] {
                assert!(!header.field.equiv(private), "sent {private} to peer");
            }
        }
        incoming
            .respond(
                Response::from_string(input.clone())
                    .with_header(Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
            )
            .unwrap();
        let _ = sent.send(());
    });
    let network = mesh::Mesh::new(remote);
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    network.configure(&mut command);
    let (gateway, address) = serve(command);
    await_state(&mut db, "SELECT json(count(*)) FROM registry_peers WHERE node_id='go-node' AND mesh=1 AND removed=0", &json!(1));
    drop(db);
    let origin = format!("http://{address}");
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(1250)))
            .build(),
    );
    let response = client
        .get(format!("{origin}/api/events"))
        .header("Origin", &origin)
        .header("Cookie", "agentpack_session=viewer")
        .call()
        .unwrap();
    assert_eq!(response.status(), relay.browser_status);
    assert_eq!(response.headers()["Content-Type"], "text/event-stream");
    let mut wanted = relay.observed.iter().peekable();
    for line in BufReader::new(response.into_body().into_reader()).lines() {
        let line = line.unwrap();
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let event: Value = serde_json::from_str(data).unwrap();
        assert_ne!(event["topic"], "nested-fixture", "forwarded a nested event");
        if event["topic"] == "direct-fixture" {
            assert_eq!(
                wanted.peek().unwrap()["topic"],
                "direct-fixture",
                "missing nodes or peer state before the direct event"
            );
        }
        if wanted.peek().is_some_and(|expected| {
            event["topic"] == expected["topic"]
                && event["node"].as_str().unwrap_or("") == expected["node"]
        }) {
            wanted.next();
        }
        if wanted.peek().is_none() {
            break;
        }
    }
    assert!(wanted.peek().is_none(), "incomplete browser replay");
    received.try_recv().unwrap();
    replay.check_budget(name);

    // Both the browser's regular machine list and MCP list_nodes use this route.
    let nodes: Value = serde_json::from_reader(
        client
            .get(format!("{origin}/api/nodes"))
            .header("Cookie", "agentpack_session=viewer")
            .call()
            .unwrap()
            .into_body()
            .into_reader(),
    )
    .unwrap();
    assert!(nodes
        .as_array()
        .unwrap()
        .iter()
        .any(|node| node["id"] == "go-node" && node["online"] == true));
    drop(gateway);
    drop(peer);
}

#[test]
fn a_returning_owner_sends_a_gap_before_what_was_missed() {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let (_peer, remote) = mesh::FakeServer::tcp(move |incoming| {
        let Some(since) = incoming.url().strip_prefix("/api/sessions/session-chat/conversation?since=")
            .and_then(|rest| rest.strip_suffix("&stream=1")?.parse::<i64>().ok())
        else {
            return mesh::discovery(incoming);
        };
        // The stream breaks after each entry.
        let seq = since + 1;
        let body = format!("id: {seq}\ndata: {{\"seq\":{seq},\"kind\":\"prompt\",\"payload\":{{}}}}\n\n");
        let _ = incoming.respond(
            Response::from_string(body)
                .with_header(Header::from_bytes("Content-Type", "text/event-stream").unwrap()),
        );
    });
    let network = mesh::Mesh::new(remote);
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    network.configure(&mut command);
    let (_gateway, address) = serve(command);
    await_state(&mut db, "SELECT json(count(*)) FROM registry_peers WHERE node_id='go-node' AND mesh=1 AND removed=0", &json!(1));
    let origin = format!("http://{address}");
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(3))).build(),
    );
    let response = client
        .get(format!("{origin}/api/events?session=session-chat&owner=go-node&since=0"))
        .header("Origin", &origin)
        .header("Cookie", "agentpack_session=viewer")
        .call()
        .unwrap();
    let kinds: Vec<_> = BufReader::new(response.into_body().into_reader())
        .lines()
        .filter_map(|line| line.unwrap().strip_prefix("event: conversation").map(str::to_owned))
        .take(3)
        .collect();
    assert_eq!(kinds, ["", "_gap", ""]);
}

#[test]
fn an_ended_chat_that_once_lost_entries_still_sends_everything_saved() {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    super::sql(
        &mut db,
        r#"INSERT INTO sessions(id,node_id,harness,transport,conversation_state,last_seq,ended_at,conversation_truncated)
        VALUES ('session-ended','rust-node','claude','acp','idle',3,42,1);
        INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-ended',1,'{"seq":1,"kind":"prompt"}'),
            ('session-ended',2,'{"seq":2,"kind":"prompt"}'), ('session-ended',3,'{"seq":3,"kind":"prompt"}')"#,
    );
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_server, address) = serve(command);
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(2))).build(),
    );
    let response = client
        .get(format!("http://{address}/api/events?session=session-ended&owner=rust-node&since=0"))
        .header("Cookie", "agentpack_session=viewer")
        .call()
        .unwrap();
    let entries: Vec<_> = BufReader::new(response.into_body().into_reader())
        .lines()
        .filter_map(|line| {
            let entry: Value = serde_json::from_str(line.unwrap().strip_prefix("data: ")?).ok()?;
            (entry["kind"] == "prompt").then(|| entry["seq"].as_i64().unwrap())
        })
        .take(3)
        .collect();
    assert_eq!(entries, [1, 2, 3]);
}

#[test]
fn event_session_rows_expose_native_notification_signal() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = super::super::db::init_db(&replay, &library);
    seed_mesh_owner(&mut db);
    super::sql(
        &mut db,
        r#"INSERT INTO sessions(id,node_id,harness,transport,conversation_state,last_seq,parent_id)
        VALUES ('session-parent','rust-node','claude','acp','working',2,''), ('session-child','rust-node','claude','acp','idle',5,'session-parent')"#,
    );
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("AGENTPACK_TEST_STATE_POLL", "15ms");
    let (_server, address) = serve(command);
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(2)))
            .build(),
    );
    let response = client
        .get(format!("http://{address}/api/events"))
        .header("Cookie", "agentpack_session=viewer")
        .call()
        .unwrap();
    let mut events = BufReader::new(response.into_body().into_reader())
        .lines()
        .filter_map(|line| {
            let line = line.unwrap();
            line.strip_prefix("data: ")
                .and_then(|data| serde_json::from_str::<Value>(data).ok())
        });
    assert!(events.by_ref().any(|event| event["topic"] == "state"));
    super::sql(
        &mut db,
        r#"UPDATE sessions SET conversation_state='idle',last_seq=3,waiting='[{"kind":"task","until":9000000000000}]' WHERE id='session-parent'"#,
    );
    assert!(events.any(|event| event["topic"] == "state"
        && event["tables"]
            .as_array()
            .is_some_and(|tables| tables.contains(&json!("sessions")))));
    let read = |id| {
        let response = client
            .get(format!("http://{address}/api/sessions/{id}"))
            .header("Cookie", "agentpack_session=viewer")
            .call()
            .unwrap();
        serde_json::from_reader::<_, Value>(response.into_body().into_reader()).unwrap()
    };
    let parent = read("session-parent");
    assert_eq!(parent["conversation_state"], "idle");
    assert_eq!(parent["last_seq"], 3);
    assert_eq!(parent["waiting"][0]["until"], 9000000000000i64);
    assert!(parent.get("parent_id").is_none());
    assert_eq!(read("session-child")["parent_id"], "session-parent");
}
