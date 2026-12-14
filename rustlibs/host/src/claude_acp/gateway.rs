use super::*;
use std::io::BufReader;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::Instant;

const START_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_START_FRAME: u64 = 4 << 20;

pub(crate) struct Adapter {
    child: Child,
    io: BufReader<Socket>,
    session: Session,
    pub(crate) native_id: String,
}

impl Adapter {
    pub(crate) fn start(
        claude: &Path,
        cwd: &Path,
        plugins: PathBuf,
        replace: bool,
        code_mode: bool,
        resume: &str,
    ) -> Result<Self, String> {
        let (mut command, cache_lock, session) =
            prepare_adapter(claude, plugins, replace, code_mode)?;
        let (host, child) = UnixStream::pair().map_err(|e| e.to_string())?;
        let stdout = child.try_clone().map_err(|e| e.to_string())?;
        let child = command
            .current_dir(cwd)
            .stdin(OwnedFd::from(child))
            .stdout(OwnedFd::from(stdout))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        drop(command);
        drop(cache_lock);
        let mut adapter = Self {
            child,
            io: BufReader::new(Socket {
                stream: host,
                deadline: Instant::now() + START_TIMEOUT,
            }),
            session,
            native_id: String::new(),
        };
        let initialized = adapter.call(
            1,
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        )?;
        if initialized["protocolVersion"].as_u64() != Some(1) {
            return Err("invalid Claude ACP protocol version".into());
        }
        let mut params = json!({"cwd":cwd,"mcpServers":[]});
        adapter.native_id = if resume.is_empty() {
            let result = adapter.call(2, "session/new", params)?;
            result["sessionId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 4096)
                .ok_or("invalid Claude ACP session ID")?
                .to_owned()
        } else {
            if initialized["agentCapabilities"]["loadSession"] != true {
                return Err("Claude ACP adapter cannot load the saved session".into());
            }
            params["sessionId"] = json!(resume);
            adapter.call(2, "session/load", params)?;
            resume.to_owned()
        };
        Ok(adapter)
    }

    pub(crate) fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn call(&mut self, id: u64, method: &str, params: Value) -> Result<Value, String> {
        let frame =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
                .map_err(|e| e.to_string())?;
        let mut frame = self.session.rewrite(&frame)?.unwrap_or(frame);
        frame.push(b'\n');
        let socket = self.io.get_mut();
        socket
            .stream
            .set_write_timeout(Some(socket.remaining().map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        socket.stream.write_all(&frame).map_err(|e| e.to_string())?;
        let mut line = Vec::new();
        loop {
            line.clear();
            let size = (&mut self.io)
                .take(MAX_START_FRAME + 1)
                .read_until(b'\n', &mut line)
                .map_err(|e| e.to_string())? as u64;
            if size == 0 || size > MAX_START_FRAME || line.last() != Some(&b'\n') {
                return Err("invalid Claude ACP startup frame length".into());
            }
            let mut frame: Value = serde_json::from_slice(&line).map_err(|e| e.to_string())?;
            if frame["jsonrpc"] != "2.0" {
                return Err("invalid Claude ACP startup frame".into());
            }
            if frame.get("method").is_some() && frame.get("id").is_none() {
                continue;
            }
            if frame["id"].as_u64() == Some(id)
                && frame.get("method").is_none()
                && frame.get("error").is_none()
                && frame["result"].is_object()
            {
                return Ok(frame["result"].take());
            }
            return Err(format!("Claude ACP {method} failed"));
        }
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Socket {
    stream: UnixStream,
    deadline: Instant,
}

impl Socket {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for Socket {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(out)
    }
}
