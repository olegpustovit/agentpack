use super::*;
use std::io::Read;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_http::Response;

#[allow(dead_code)]
#[path = "gateway_mesh.rs"]
mod mesh;

#[derive(Deserialize)]
struct Exchange {
    method: String,
    path: String,
    status: u16,
    events: Value,
}

fn projection(events: &[Event]) -> Value {
    json!(events.iter().map(|event| json!({
        "name":event.name,"kind":event.kind,"trace_id":event.trace_id,
        "error_trace":event.error_trace,"original_node":!event.node_id.is_empty() && event.node_id != "main"
    })).collect::<Vec<_>>())
}

#[test]
fn recorded_gateway_logs_forward() {
    let name = "TestRustLogsForwardGoParity";
    let started = Instant::now();
    let Some(source) = std::env::var_os("AGENTPACK_RUST_DB") else {
        assert!(std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none());
        return;
    };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/parity")
        .join(name);
    let exchanges: Vec<Exchange> =
        serde_json::from_slice(&fs::read(fixtures.join("peer.json")).unwrap()).unwrap();
    let retained: Value =
        serde_json::from_slice(&fs::read(fixtures.join("retained.json")).unwrap()).unwrap();
    let pending = Arc::new(Mutex::new(std::collections::VecDeque::from(exchanges)));
    let responder = pending.clone();
    let event_page = Mutex::new(Vec::<Event>::new());
    let (main, addr) = mesh::FakeServer::tcp(move |mut request| {
        let expected = responder
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected diagnostic round trip");
        assert_eq!(request.method().as_str(), expected.method);
        assert_eq!(request.url(), expected.path);
        if expected.method == "POST" {
            let mut input = Vec::new();
            request.as_reader().read_to_end(&mut input).unwrap();
            let batch: trace::Page = serde_json::from_slice(&input).unwrap();
            assert_eq!(projection(&batch.events), expected.events);
            let node = &batch.events[0].node_id;
            assert!(batch.events.iter().all(|e| &e.node_id == node));
            assert!(batch.events.iter().all(Event::valid));
            if expected.status == 204 {
                // The Go Main returns the same spans in timestamp order when read back.
                let mut events = batch.events;
                events.sort_by(|a, b| a.order().cmp(&b.order()));
                *event_page.lock().unwrap() = events;
            }
            request.respond(Response::empty(expected.status)).unwrap();
        } else {
            let events = event_page.lock().unwrap();
            assert_eq!(projection(&events), expected.events);
            let mut descending = events.clone();
            descending.reverse();
            assert_eq!(projection(&descending), retained);
            request
                .respond(
                    Response::from_string(json!({"events":*events}).to_string())
                        .with_status_code(expected.status),
                )
                .unwrap();
        }
    });
    let mesh = mesh::Mesh::with_ids(addr, "source", "main");
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("agentpack");
    let bytes = fs::read(source).unwrap();
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let lib = home.join("agentpack-libs/db/1.2.3").join(&digest);
    fs::create_dir_all(&lib).unwrap();
    fs::write(
        lib.join(format!("libap_db{}", std::env::consts::DLL_SUFFIX)),
        bytes,
    )
    .unwrap();
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin/arm64",
        ("macos", "x86_64") => "darwin/amd64",
        ("linux", "x86_64") => "linux/amd64",
        ("linux", "aarch64") => "linux/arm64",
        target => panic!("unsupported target {target:?}"),
    };
    let lock = json!({"pins":{"db":{"abi_major":1,"libraries":[{"name":"db","version":"1.2.3","sha256":{target:digest}}]}}});
    fs::write(home.join("libs.lock"), lock.to_string()).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .env_clear()
        .env("AGENTPACK_HOME", &home)
        .env("AGENTPACK_TEST_HOME", root.path())
        .env("PATH", "")
        .current_dir(root.path())
        .args(["--ignored", "--exact", "state::obs::store::go_main"]);
    for key in [
        "HOME",
        "USERPROFILE",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "GROK_HOME",
        "OPENCODE_DATA_DIR",
    ] {
        let dir = root.path().join(key);
        fs::create_dir(&dir).unwrap();
        command.env(key, dir);
    }
    mesh.configure(&mut command);
    let child_stdout = root.path().join("child.stdout");
    command.stdout(fs::File::create(&child_stdout).unwrap());
    let mut child = command.spawn().unwrap();
    let deadline = started + Duration::from_secs(2);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{}", fs::read_to_string(&child_stdout).unwrap());
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("diagnostic replay missed its deadline");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(pending.lock().unwrap().is_empty());
    drop((mesh, main));
    assert!(started.elapsed() < Duration::from_secs(2));
}
