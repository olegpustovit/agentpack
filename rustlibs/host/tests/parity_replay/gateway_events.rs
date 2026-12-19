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
