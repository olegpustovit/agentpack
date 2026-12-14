use super::*;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::io::BufReader;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::time::Instant;

const START_TIMEOUT: Duration = Duration::from_secs(5);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FRAME: u64 = 4 << 20;
const MAX_TURN_WIRE: u64 = 16 << 20;
const MAX_REPLY_TEXT: usize = 256 << 10;

pub(crate) struct Adapter {
    child: Child,
    io: BufReader<Socket>,
    next_id: u64,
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
        let (mut command, cache_lock, mut session) =
            prepare_adapter(claude, plugins, replace, code_mode)?;
        let (host, child) = UnixStream::pair().map_err(|e| e.to_string())?;
        let stdout = child.try_clone().map_err(|e| e.to_string())?;
        let child = command
            .current_dir(cwd)
            .process_group(0)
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
            next_id: 1,
            native_id: String::new(),
        };
        let initialized = adapter.call(
            "initialize",
            json!({"protocolVersion":1,"clientCapabilities":{}}),
            None,
            |_| Ok(()),
        )?;
        if initialized["protocolVersion"].as_u64() != Some(1) {
            return Err("invalid Claude ACP protocol version".into());
        }
        let mut params = json!({"cwd":cwd,"mcpServers":[]});
        adapter.native_id = if resume.is_empty() {
            let result = adapter.call("session/new", params, Some(&mut session), |_| Ok(()))?;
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
            adapter.call("session/load", params, Some(&mut session), |_| Ok(()))?;
            resume.to_owned()
        };
        Ok(adapter)
    }

    pub(crate) fn running(&self) -> bool {
        // Keep the leader waitable until drop has signalled its process group.
        matches!(
            waitid(
                WaitId::Pid(self.pid()),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT
            ),
            Ok(None)
        )
    }

    fn pid(&self) -> Pid {
        Pid::from_child(&self.child)
    }

    pub(crate) fn socket(&self) -> io::Result<UnixStream> {
        self.io.get_ref().stream.try_clone()
    }

    pub(crate) fn prompt(
        &mut self,
        text: &str,
        mut emit: impl FnMut(&str) -> Result<(), String>,
    ) -> Result<&'static str, String> {
        self.io.get_mut().deadline = Instant::now() + PROMPT_TIMEOUT;
        let session_id = self.native_id.clone();
        let mut bytes = 0;
        let mut chunks = 0;
        let result = self.call(
            "session/prompt",
            json!({"sessionId":session_id,"prompt":[{"type":"text","text":text}]}),
            None,
            |frame| {
                let params = &frame["params"];
                let update = &params["update"];
                let content = &update["content"];
                if frame["method"] == "session/update"
                    && params["sessionId"].as_str() == Some(session_id.as_str())
                    && update["sessionUpdate"] == "agent_message_chunk"
                    && content["type"] == "text"
                {
                    let chunk = content["text"].as_str().ok_or("invalid Claude ACP text")?;
                    if chunk.is_empty() {
                        return Ok(());
                    }
                    if chunk.len() > MAX_REPLY_TEXT - bytes || chunks == 1024 {
                        return Err("Claude ACP reply exceeds the text limit".into());
                    }
                    bytes += chunk.len();
                    chunks += 1;
                    emit(chunk)?;
                }
                Ok(())
            },
        )?;
        let stop_reason = match result["stopReason"].as_str() {
            Some("end_turn") => "end_turn",
            Some("max_tokens") => "max_tokens",
            Some("max_turn_requests") => "max_turn_requests",
            Some("refusal") => "refusal",
            Some("cancelled") => "cancelled",
            _ => return Err("invalid Claude ACP stop reason".into()),
        };
        Ok(stop_reason)
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        rewrite: Option<&mut Session>,
        mut notify: impl FnMut(&Value) -> Result<(), String>,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let frame =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
                .map_err(|e| e.to_string())?;
        let mut frame = match rewrite {
            Some(session) => session.rewrite(&frame)?.unwrap_or(frame),
            None => frame,
        };
        frame.push(b'\n');
        let socket = self.io.get_mut();
        socket
            .stream
            .set_write_timeout(Some(socket.remaining().map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
        socket.stream.write_all(&frame).map_err(|e| e.to_string())?;
        let mut line = Vec::new();
        let mut budget = MAX_TURN_WIRE;
        loop {
            self.io.get_ref().remaining().map_err(|e| e.to_string())?;
            line.clear();
            let size = (&mut self.io)
                .take(MAX_FRAME.min(budget) + 1)
                .read_until(b'\n', &mut line)
                .map_err(|e| e.to_string())? as u64;
            if size == 0 || size > MAX_FRAME.min(budget) || line.last() != Some(&b'\n') {
                return Err("invalid Claude ACP frame length".into());
            }
            budget -= size;
            let mut frame: Value = serde_json::from_slice(&line).map_err(|e| e.to_string())?;
            if frame["jsonrpc"] != "2.0" {
                return Err("invalid Claude ACP frame".into());
            }
            if frame.get("method").is_some() && frame.get("id").is_none() {
                notify(&frame)?;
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
        let _ = kill_process_group(self.pid(), Signal::KILL);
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
