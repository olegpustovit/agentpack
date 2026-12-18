use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use url::Url;

const WIRE: usize = 2 << 20;

type Connection = Result<Value, Error>;

pub(super) enum Error {
    Unauthorized,
    Closed,
}

pub(super) struct Transport {
    wire: Wire,
    disconnected: bool,
}

enum Wire {
    Http(Http),
    Stdio(Process),
}

struct Http {
    client: ureq::Agent,
    endpoint: Url,
    headers: Secrets,
    session: String,
    version: String,
    legacy: Option<Receiver<(String, String)>>,
}

struct Process {
    child: Child,
    requests: SyncSender<(Vec<u8>, Option<u64>)>,
    replies: Receiver<Connection>,
}

fn remaining(deadline: Instant) -> Result<Duration, Error> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or(Error::Closed)
}

fn record(sent: &mut Vec<Zeroizing<String>>, value: &str) {
    if !value.is_empty() && !sent.iter().any(|old| old.as_str() == value) {
        sent.push(Zeroizing::new(value.to_owned()));
    }
}

fn track_header(sent: &mut Vec<Zeroizing<String>>, name: &str, value: &str) {
    record(sent, value);
    if name.eq_ignore_ascii_case("authorization") {
        if let Some((_, token)) = value.split_once(' ') {
            record(sent, token.trim());
        }
    }
}

impl Transport {
    pub(super) fn open(
        binding: &Binding,
        secret: Option<&vault::Delivery>,
        sent: &mut Vec<Zeroizing<String>>,
        deadline: Instant,
    ) -> Result<Self, String> {
        let wire = if binding.command.is_empty() {
            let endpoint = Url::parse(&binding.url).map_err(|_| UNAVAILABLE_MCP)?;
            if !matches!(endpoint.scheme(), "http" | "https")
                || endpoint.host_str().is_none()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
            {
                return Err(UNAVAILABLE_MCP.into());
            }
            let client = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .http_status_as_error(false)
                    .max_redirects(0)
                    .build(),
            );
            let mut http = Http {
                client,
                endpoint,
                headers: BTreeMap::new(),
                session: String::new(),
                version: String::new(),
                legacy: None,
            };
            http.set_headers(binding, secret.map(|s| &s.headers), sent);
            if binding.sse {
                http.sse(deadline).map_err(|_| UNAVAILABLE_MCP)?;
            }
            Wire::Http(http)
        } else {
            if !binding.url.is_empty() {
                return Err(UNAVAILABLE_MCP.into());
            }
            Wire::Stdio(Process::open(binding, secret, sent).map_err(|_| UNAVAILABLE_MCP)?)
        };
        Ok(Self {
            wire,
            disconnected: false,
        })
    }

    pub(super) fn headers(
        &mut self,
        binding: &Binding,
        headers: &Secrets,
        sent: &mut Vec<Zeroizing<String>>,
    ) {
        if let Wire::Http(http) = &mut self.wire {
            http.set_headers(binding, Some(headers), sent);
        }
    }

    pub(super) fn request(&mut self, message: Value, id: u64, deadline: Instant) -> Connection {
        let result = self.send(message, Some(id), deadline);
        self.disconnected |= matches!(result, Err(Error::Closed));
        result
    }

    pub(super) fn initialized(&mut self, version: &str, deadline: Instant) -> Result<(), String> {
        if let Wire::Http(http) = &mut self.wire {
            http.version = version.to_owned();
        }
        self.send(
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            None,
            deadline,
        )
        .map(|_| ())
        .map_err(|_| UNAVAILABLE_MCP.into())
    }

    pub(super) fn disconnected(&self) -> bool {
        self.disconnected
    }

    fn send(&mut self, data: Value, id: Option<u64>, deadline: Instant) -> Connection {
        let data = serde_json::to_vec(&data).map_err(|_| Error::Closed)?;
        if data.len() > WIRE {
            return Err(Error::Closed);
        }
        match &mut self.wire {
            Wire::Http(http) => http.post(&data, id, deadline),
            Wire::Stdio(process) => {
                process
                    .requests
                    .try_send((data, id))
                    .map_err(|_| Error::Closed)?;
                process
                    .replies
                    .recv_timeout(remaining(deadline)?)
                    .map_err(|_| Error::Closed)?
            }
        }
    }
}

impl Http {
    fn set_headers(
        &mut self,
        binding: &Binding,
        secrets: Option<&Secrets>,
        sent: &mut Vec<Zeroizing<String>>,
    ) {
        self.headers = binding
            .headers
            .iter()
            .map(|(key, value)| {
                track_header(sent, key, value);
                (key.to_ascii_lowercase(), Zeroizing::new(value.clone()))
            })
            .collect();
        for (key, value) in secrets.into_iter().flatten() {
            track_header(sent, key, value);
            self.headers.insert(key.to_ascii_lowercase(), value.clone());
        }
    }

    fn sse(&mut self, deadline: Instant) -> Result<(), Error> {
        let mut req = self
            .client
            .get(self.endpoint.as_str())
            .header("Accept", "text/event-stream");
        for (key, value) in &self.headers {
            req = req.header(key, value.as_str());
        }
        let available = remaining(deadline)?;
        let response = req
            .config()
            .timeout_connect(Some(available))
            .timeout_recv_response(Some(available))
            .timeout_global(Some(IDLE + DISCOVERY))
            .build()
            .call()
            .map_err(|_| Error::Closed)?;
        if !response.status().is_success() {
            return Err(status(response.status().as_u16()));
        }
        let mut stream = BufReader::new(response.into_body().into_reader());
        let (send, read) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("code-mcp-sse".into())
            .spawn(move || {
                while let Ok(event) = sse_event(&mut stream) {
                    if send.send(event).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| Error::Closed)?;
        let (event, endpoint) = read
            .recv_timeout(remaining(deadline)?)
            .map_err(|_| Error::Closed)?;
        if event != "endpoint" {
            return Err(Error::Closed);
        }
        let endpoint = self.endpoint.join(&endpoint).map_err(|_| Error::Closed)?;
        if endpoint.origin() != self.endpoint.origin()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
        {
            return Err(Error::Closed);
        }
        self.endpoint = endpoint;
        self.legacy = Some(read);
        Ok(())
    }

    fn post(&mut self, data: &[u8], id: Option<u64>, deadline: Instant) -> Connection {
        let mut req = self.client.post(self.endpoint.as_str());
        for (key, value) in &self.headers {
            if !matches!(
                key.as_str(),
                "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "accept"
                    | "content-type"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
            ) {
                req = req.header(key, value.as_str());
            }
        }
        req = req
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if !self.session.is_empty() {
            req = req.header("Mcp-Session-Id", &self.session);
        }
        if !self.version.is_empty() {
            req = req.header("Mcp-Protocol-Version", &self.version);
        }
        let response = req
            .config()
            .timeout_global(Some(remaining(deadline)?))
            .build()
            .send(data)
            .map_err(|_| Error::Closed)?;
        if !response.status().is_success() {
            return Err(status(response.status().as_u16()));
        }
        if let Some(session) = response
            .headers()
            .get("Mcp-Session-Id")
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
        {
            self.session = session.to_owned();
        }
        let Some(id) = id else {
            return Ok(Value::Null);
        };
        if let Some(stream) = self.legacy.as_mut() {
            return event_reply(id, || {
                stream
                    .recv_timeout(remaining(deadline)?)
                    .map_err(|_| Error::Closed)
            });
        }
        let sse = response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let mut data = response.into_body().into_reader();
        if sse {
            let mut reader = BufReader::new(data);
            return event_reply(id, || {
                remaining(deadline)?;
                sse_event(&mut reader)
            });
        }
        let mut buf = Vec::new();
        data.by_ref()
            .take(WIRE as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|_| Error::Closed)?;
        if buf.len() > WIRE {
            return Err(Error::Closed);
        }
        rpc_reply(&buf, id)?.ok_or(Error::Closed)
    }
}

fn status(code: u16) -> Error {
    if code == 401 {
        Error::Unauthorized
    } else {
        Error::Closed
    }
}

fn rpc_reply(data: &[u8], id: u64) -> Result<Option<Value>, Error> {
    let value: Value = serde_json::from_slice(data).map_err(|_| Error::Closed)?;
    if value["jsonrpc"] != "2.0" {
        return Err(Error::Closed);
    }
    Ok(
        (value["id"] == id && (value.get("result").is_some() || value.get("error").is_some()))
            .then_some(value),
    )
}

fn line(reader: &mut impl BufRead, value: &mut String) -> Result<(), Error> {
    value.clear();
    let n = reader
        .take(WIRE as u64 + 1)
        .read_line(value)
        .map_err(|_| Error::Closed)?;
    if n == 0 || n > WIRE {
        return Err(Error::Closed);
    }
    Ok(())
}

fn sse_event(reader: &mut impl BufRead) -> Result<(String, String), Error> {
    let (mut event, mut data, mut text) = (String::new(), String::new(), String::new());
    loop {
        line(reader, &mut text)?;
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            if !data.is_empty() {
                data.pop();
                return Ok((event, data));
            }
            event.clear();
            continue;
        }
        let Some((key, value)) = text.split_once(':') else {
            continue;
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match key {
            "event" => event = value.to_owned(),
            "data" => {
                if data.len() + value.len() >= WIRE {
                    return Err(Error::Closed);
                }
                data.push_str(value);
                data.push('\n');
            }
            _ => (),
        }
    }
}

fn event_reply(id: u64, mut next: impl FnMut() -> Result<(String, String), Error>) -> Connection {
    loop {
        let (kind, data) = next()?;
        if matches!(kind.as_str(), "" | "message") {
            if let Some(reply) = rpc_reply(data.as_bytes(), id)? {
                return Ok(reply);
            }
        }
    }
}

fn expand(value: &str) -> String {
    static ENV: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\$\{([^}]+)\}|\$([a-zA-Z0-9_]+)").unwrap());
    ENV.replace_all(value, |parts: &regex::Captures<'_>| {
        let variable = parts.get(1).or_else(|| parts.get(2)).unwrap().as_str();
        let (name, fallback) = variable.split_once(":-").unwrap_or((variable, ""));
        std::env::var(name)
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    })
    .into_owned()
}

impl Process {
    fn open(
        binding: &Binding,
        secret: Option<&vault::Delivery>,
        sent: &mut Vec<Zeroizing<String>>,
    ) -> Result<Self, Error> {
        let executable = expand(&binding.command);
        let cwd = std::path::Path::new(&binding.cwd);
        let executable = if executable.contains(std::path::MAIN_SEPARATOR) {
            cwd.join(executable).into_os_string()
        } else {
            executable.into()
        };
        let mut command = Command::new(executable);
        command
            .args(binding.args.iter().map(|arg| expand(arg)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        for (key, value) in &binding.env {
            let value = expand(value);
            record(sent, &value);
            command.env(key, value);
        }
        for (key, value) in secret.into_iter().flat_map(|s| &s.env) {
            record(sent, value);
            command.env(key, value.as_str());
        }
        let mut child = command.spawn().map_err(|_| Error::Closed)?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (requests, recv) = mpsc::sync_channel::<(Vec<u8>, Option<u64>)>(1);
        let (send, replies) = mpsc::sync_channel(1);
        let process = Self {
            child,
            requests,
            replies,
        };
        std::thread::Builder::new()
            .name("code-mcp-stdio".into())
            .spawn(move || {
                let mut data = String::new();
                for (message, id) in recv {
                    let result = (|| {
                        input
                            .write_all(&message)
                            .and_then(|()| input.write_all(b"\n"))
                            .map_err(|_| Error::Closed)?;
                        let Some(id) = id else {
                            return Ok(Value::Null);
                        };
                        loop {
                            line(&mut output, &mut data)?;
                            if let Some(reply) = rpc_reply(data.as_bytes(), id)? {
                                return Ok(reply);
                            }
                        }
                    })();
                    let closed = result.is_err();
                    if send.send(result).is_err() || closed {
                        break;
                    }
                }
            })
            .map_err(|_| Error::Closed)?;
        Ok(process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Ok(id) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
