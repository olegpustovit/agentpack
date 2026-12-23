use serde::Deserialize;
use serde_json::json;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Request, Response, Server};

pub(super) struct FakeServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeServer {
    pub(super) fn tcp(handle: impl FnMut(Request) + Send + 'static) -> (Self, SocketAddr) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let address = server.server_addr().to_ip().unwrap();
        (Self::new(server, handle), address)
    }

    fn new(server: Server, mut handle: impl FnMut(Request) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let thread = thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                if let Some(request) = server.recv_timeout(Duration::from_millis(10)).unwrap() {
                    if let Ok(stream) = request.upgrade_socket() {
                        let timeout = Some(Duration::from_secs(1));
                        stream.set_read_timeout(timeout).unwrap();
                        stream.set_write_timeout(timeout).unwrap();
                    }
                    handle(request);
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let result = self.thread.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

pub(super) struct Mesh {
    _daemon: FakeServer,
    socket: tempfile::TempDir,
    ports: [SocketAddr; 2],
    pub(super) inbound: SocketAddr,
}

impl Mesh {
    pub(super) fn new(peer: SocketAddr) -> Self {
        Self::with_ids(peer, "rust-node", "go-node")
    }

    pub(super) fn with_ids(peer: SocketAddr, local: &str, remote: &str) -> Self {
        let reservation = TcpListener::bind("127.0.0.1:0").unwrap();
        Self::side([peer, reservation.local_addr().unwrap()], 1, local, remote)
    }

    pub(super) fn pair(first: &str, second: &str) -> (Self, Self) {
        let left = TcpListener::bind("127.0.0.1:0").unwrap();
        let right = TcpListener::bind("127.0.0.1:0").unwrap();
        let ports = [left.local_addr().unwrap(), right.local_addr().unwrap()];
        (Self::side(ports, 0, first, second), Self::side(ports, 1, second, first))
    }

    fn side(ports: [SocketAddr; 2], own: usize, local: &str, remote: &str) -> Self {
        let socket = tempfile::tempdir_in("/tmp").unwrap();
        let status = json!({
            "BackendState":"Running",
            "Self":{"ID":local,"HostName":"rust","UserID":7,"Online":true,"TailscaleIPs":[format!("100.64.0.{}", own + 1)]},
            "Peer":{
                "go":{"ID":remote,"HostName":"go","UserID":7,"Online":true,"TailscaleIPs":[format!("100.64.0.{}", 2 - own)]},
                "blocked":{"ID":"blocked","HostName":"blocked","UserID":8,"Online":true}
            }
        });
        let whois =
            json!({"Node":{"ID":10,"StableID":remote,"User":7,"Addresses":["127.0.0.1/32"]}});
        let daemon = FakeServer::new(
            Server::http_unix(&socket.path().join("ts")).unwrap(),
            move |r| {
                let url = r.url();
                let reply = if url.starts_with("/localapi/v0/status") {
                    Response::from_string(status.to_string())
                } else if url == "/localapi/v0/whois?addr=127.0.0.1" {
                    Response::from_string(whois.to_string())
                } else {
                    Response::from_string("").with_status_code(404)
                };
                let _ = r.respond(reply);
            },
        );
        Self {
            _daemon: daemon,
            socket,
            ports,
            inbound: ports[own],
        }
    }

    pub(super) fn configure(&self, command: &mut std::process::Command) {
        command.env("TS_SOCKET", self.socket.path().join("ts")).env(
            "AGENTPACK_TEST_MESH_PORTS",
            format!("{},{}", self.ports[0].port(), self.ports[1].port()),
        );
    }

    pub(super) fn ready(&self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while TcpStream::connect_timeout(&self.inbound, Duration::from_millis(20)).is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "peer listener missed startup deadline"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[derive(Deserialize, Clone)]
pub(super) struct Exchange {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) request: std::collections::BTreeMap<String, String>,
    pub(super) input: String,
    pub(super) status: u16,
    pub(super) body: String,
    #[serde(default)]
    pub(super) body_b64: String,
}

impl Exchange {
    pub(super) fn respond(&self, request: Request) {
        self.respond_with(request, |_| {});
    }

    pub(super) fn respond_with(
        &self,
        mut request: Request,
        normalize: impl FnOnce(&mut serde_json::Value),
    ) {
        assert_eq!(request.method().as_str(), self.method);
        assert_eq!(request.url(), self.path);
        for (name, value) in &self.request {
            let header = request
                .headers()
                .iter()
                .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
                .unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(header.value.as_str(), value);
        }
        for header in request.headers() {
            assert!(
                !["Authorization", "Cookie", "Origin"]
                    .iter()
                    .any(|name| header.field.as_str().as_str().eq_ignore_ascii_case(name)),
                "forwarded {}",
                header.field
            );
        }
        let mut input = String::new();
        request.as_reader().read_to_string(&mut input).unwrap();
        if let Ok(mut actual) = serde_json::from_str::<serde_json::Value>(&input) {
            normalize(&mut actual);
            assert_eq!(
                actual,
                serde_json::from_str::<serde_json::Value>(&self.input).unwrap()
            );
        } else {
            assert_eq!(input, self.input);
        }
        let (body, content_type) = if self.body_b64.is_empty() {
            (self.body.as_bytes().to_vec(), "application/json")
        } else {
            use base64::{engine::general_purpose::STANDARD, Engine};
            (
                STANDARD.decode(&self.body_b64).unwrap(),
                "application/octet-stream",
            )
        };
        let _ = request.respond(
            Response::from_data(body)
                .with_status_code(self.status)
                .with_header(tiny_http::Header::from_bytes("Content-Type", content_type).unwrap()),
        );
    }
}

pub(super) fn discovery(request: Request) {
    let (status, body) = if request.url() == "/peer" {
        (200, r#"{"id":"go-node","claimed":true}"#)
    } else {
        (404, "")
    };
    let _ = request.respond(Response::from_string(body).with_status_code(status));
}
