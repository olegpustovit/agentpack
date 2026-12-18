use super::{fixture, fs, replay_crew, Deserialize, Duration, HttpObservation};
use serde_json::Value;
use std::{
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
};
use tiny_http::{Header, Response, Server};

pub(super) const SCENARIO: &str = "TestRustCrewTellWakeGoParity";

#[derive(Deserialize)]
struct PeerRecording {
    local_api: Value,
    offline_status: u16,
    delivery: HttpObservation,
}

pub(super) struct Peer {
    stop: Arc<AtomicBool>,
    online: Arc<AtomicBool>,
    receiver: Option<JoinHandle<(usize, usize)>>,
    _socket: tempfile::TempDir,
}

impl Peer {
    pub(super) fn start(command: &mut Command) -> Self {
        let recorded: PeerRecording =
            serde_json::from_slice(&fs::read(fixture(SCENARIO).join("peer.json")).unwrap())
                .unwrap();
        let socket = tempfile::tempdir_in("/tmp").unwrap();
        let endpoint = socket.path().join("ts.sock");
        let local = Server::http_unix(&endpoint).unwrap();
        let target = Server::http("127.0.0.1:0").unwrap();
        let port = target.server_addr().to_ip().unwrap().port();
        command
            .env("TS_SOCKET", endpoint)
            .env("AGENTPACK_TEST_MESH_PORTS", format!("{port},0"));
        let stop = Arc::new(AtomicBool::new(false));
        let online = Arc::new(AtomicBool::new(false));
        let receiver = thread::spawn({
            let stop = Arc::clone(&stop);
            let online = Arc::clone(&online);
            move || {
                let status = recorded.local_api.to_string();
                let interval = Duration::from_millis(5);
                let expected = recorded.delivery;
                let input: Value = serde_json::from_str(&expected.input).unwrap();
                let [body] = expected.body.as_deref().unwrap() else {
                    panic!("expected one recorded reply from the Crew receiver");
                };
                let (mut refused, mut delivered) = (0, 0);
                while !stop.load(Ordering::Acquire) {
                    if let Some(req) = local.recv_timeout(interval).unwrap() {
                        if req.url() == "/localapi/v0/status" {
                            let _ = req.respond(Response::from_string(&status));
                        } else {
                            let _ = req.respond(Response::empty(404));
                        }
                    }
                    let Some(mut req) = target.recv_timeout(interval).unwrap() else {
                        continue;
                    };
                    let path = percent_encoding::percent_decode_str(req.url())
                        .decode_utf8()
                        .unwrap();
                    if path != expected.path {
                        let _ = req.respond(Response::empty(404));
                        continue;
                    }
                    assert_eq!(req.method().as_str(), expected.method);
                    let header = |name| {
                        req.headers()
                            .iter()
                            .find(|h| h.field.equiv(name))
                            .map(|h| h.value.as_str())
                    };
                    for (name, value) in &expected.request {
                        let actual = req
                            .headers()
                            .iter()
                            .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name));
                        assert_eq!(actual.map(|h| h.value.as_str()), Some(value.as_str()));
                    }
                    assert!(header("Cookie").is_none());
                    assert!(header("Authorization").is_none());
                    let got: Value = serde_json::from_reader(req.as_reader()).unwrap();
                    assert_eq!(got, input);
                    if online.load(Ordering::Acquire) {
                        delivered += 1;
                        req.respond(
                            Response::from_string(body)
                                .with_header(
                                    Header::from_bytes(
                                        "Content-Type",
                                        expected.headers[0].as_bytes(),
                                    )
                                    .unwrap(),
                                )
                                .with_status_code(expected.status),
                        )
                        .unwrap();
                    } else {
                        refused += 1;
                        req.respond(Response::empty(recorded.offline_status))
                            .unwrap();
                    }
                }
                (refused, delivered)
            }
        });
        Self {
            stop,
            online,
            receiver: Some(receiver),
            _socket: socket,
        }
    }

    pub(super) fn reconnect(&self) {
        self.online.store(true, Ordering::Release);
    }

    pub(super) fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        let (refused, delivered) = self.receiver.take().unwrap().join().unwrap();
        assert!(refused >= 1);
        assert_eq!(delivered, 1);
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.receiver.take() {
            let _ = join.join();
        }
    }
}

#[test]
fn recorded_crew_tell_wake() {
    replay_crew(SCENARIO, None);
}
