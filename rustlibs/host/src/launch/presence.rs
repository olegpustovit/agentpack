use std::{
    io::IsTerminal,
    net::{Ipv4Addr, SocketAddrV4},
    path::Path,
    process::{Child, ExitStatus},
    time::Duration,
};

use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq;
use tiny_http::{Header, Method, Request, Response, Server};

const RUNNING: &str = "{\"interactive\":false,\"running\":true,\"restarting\":false,\"rows\":0,\"columns\":0,\"exit_code\":-1}\n";

struct GatewayClient {
    origin: String,
    authorization: String,
}

impl GatewayClient {
    fn existing(home: &Path) -> Option<Self> {
        #[derive(Deserialize)]
        struct NodeRecord {
            address: SocketAddrV4,
            secret: String,
        }
        let data =
            super::files::read_regular_up_to(&home.join("network/node.json"), 4096).ok()??;
        let node: NodeRecord = serde_json::from_slice(&data).ok()?;
        if *node.address.ip() != Ipv4Addr::LOCALHOST
            || node.address.port() == 0
            || node.secret.len() != 64
            || !node.secret.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            origin: format!("http://{}", node.address),
            authorization: format!("Bearer {}", node.secret),
        })
    }

    fn request(&self, method: &str, path: &str, body: &str) -> Result<(), String> {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.origin))
            .header("Authorization", &self.authorization)
            .body(body)
            .map_err(|error| error.to_string())?;
        let client: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .into();
        let reply = client.run(request).map_err(|error| error.to_string())?;
        if reply.status() == 200 {
            Ok(())
        } else {
            Err(format!("gateway presence returned {}", reply.status()))
        }
    }
}

pub(super) fn wait(
    mut child: Child,
    workspace: &Path,
    target: &'static str,
) -> Result<ExitStatus, String> {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
        && std::env::var_os("AGENTPACK_SESSION_WORKER").as_deref() != Some("1".as_ref())
    {
        if let Some(home) = crate::libraries::agentpack_home() {
            if let Some(gateway) = GatewayClient::existing(&home) {
                match Presence::start(&home, gateway, workspace, target) {
                    Ok(presence) => return presence.wait(&mut child),
                    Err(error) => {
                        crate::state::obs::command_failure(&[target.into()]);
                        eprintln!("warning: could not register native-stdio session: {error}");
                    }
                }
            }
        }
    }
    wait_child(&mut child)
}

fn wait_child(child: &mut Child) -> Result<ExitStatus, String> {
    loop {
        if let Some(status) =
            super::process::Signals::poll(child).map_err(|error| error.to_string())?
        {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Presence {
    server: Server,
    gateway: GatewayClient,
    path: String,
    auth: String,
    target: &'static str,
    _dir: tempfile::TempDir,
}

impl Presence {
    fn start(
        home: &Path,
        gateway: GatewayClient,
        workspace: &Path,
        target: &'static str,
    ) -> Result<Self, String> {
        let sessions = home.join("network/sessions");
        super::files::private_dir(&sessions)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix("session-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .tempdir_in(&sessions)
            .map_err(|error| error.to_string())?;
        let id = dir
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid session ID")?;
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|error| error.to_string())?;
        let secret: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let server = Server::http("127.0.0.1:0").map_err(|error| error.to_string())?;
        let record = json!({"id":id,"pid":std::process::id(),"address":server.server_addr().to_string(),"secret":secret});
        super::files::write_private(
            &dir.path().join("worker.json"),
            record.to_string().as_bytes(),
        )?;
        let path = format!("/api/local/sessions/{id}/presence");
        let info =
            json!({"directory":workspace,"definition_root":workspace,"harness":target,"mode":""});
        gateway.request("POST", &path, &info.to_string())?;
        Ok(Self {
            server,
            gateway,
            path,
            auth: format!("Bearer {secret}"),
            target,
            _dir: dir,
        })
    }

    fn wait(&self, child: &mut Child) -> Result<ExitStatus, String> {
        loop {
            if let Some(status) =
                super::process::Signals::poll(child).map_err(|error| error.to_string())?
            {
                return Ok(status);
            }
            match self.server.recv_timeout(Duration::from_millis(10)) {
                Ok(Some(request)) => self.handle(request, child),
                Ok(None) => (),
                Err(error) => {
                    crate::state::obs::command_failure(&[self.target.into()]);
                    eprintln!("warning: native-stdio presence stopped: {error}");
                    return wait_child(child);
                }
            }
        }
    }

    fn handle(&self, request: Request, child: &mut Child) {
        let mut auth = request
            .headers()
            .iter()
            .filter(|header| header.field.equiv("Authorization"));
        let origin = request
            .headers()
            .iter()
            .any(|header| header.field.equiv("Origin") && !header.value.as_str().is_empty());
        let path = request.url().split('?').next().unwrap_or_default();
        let mut allow = None;
        let (status, body, content_type) = if origin
            || !auth.next().is_some_and(|header| {
                bool::from(self.auth.as_bytes().ct_eq(header.value.as_str().as_bytes()))
            })
            || auth.next().is_some()
        {
            (
                401,
                "worker authentication required\n",
                "text/plain; charset=utf-8",
            )
        } else {
            match (request.method(), path) {
                (Method::Get | Method::Head, "/state") => (200, RUNNING, "application/json"),
                (Method::Get | Method::Head, "/attach") => (
                    409,
                    "this launch uses native stdio; browser input is unavailable\n",
                    "text/plain; charset=utf-8",
                ),
                (Method::Post, "/stop") => {
                    if child.kill().is_ok() {
                        (200, "{\"stopped\":true}\n", "application/json")
                    } else {
                        (409, "could not stop process\n", "text/plain; charset=utf-8")
                    }
                }
                (_, "/state" | "/attach" | "/stop") => {
                    allow = Some(if path == "/stop" { "POST" } else { "GET, HEAD" });
                    (405, "Method Not Allowed\n", "text/plain; charset=utf-8")
                }
                _ => (404, "404 page not found\n", "text/plain; charset=utf-8"),
            }
        };
        let mut reply = Response::from_data(body.as_bytes().to_vec())
            .with_status_code(status)
            .with_header(Header::from_bytes("Content-Type", content_type).unwrap());
        if let Some(allow) = allow {
            reply.add_header(Header::from_bytes("Allow", allow).unwrap());
        }
        if content_type != "application/json" {
            reply.add_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
        }
        if request.respond(reply).is_err() {
            crate::state::obs::command_failure(&[self.target.into()]);
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if self.gateway.request("DELETE", &self.path, "").is_err() {
            crate::state::obs::command_failure(&[self.target.into()]);
            eprintln!("warning: session end could not be persisted");
        }
    }
}
