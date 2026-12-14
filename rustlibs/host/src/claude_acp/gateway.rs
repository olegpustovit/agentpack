use super::*;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::io::BufReader;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::sync::Mutex;
use std::time::Instant;

const START_TIMEOUT: Duration = Duration::from_secs(5);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FRAME: u64 = 4 << 20;
const MAX_TURN_WIRE: u64 = 16 << 20;
const MAX_REPLY_TEXT: usize = 256 << 10;
const MAX_REPLY_CHUNKS: usize = 1024;
const MAX_INTERACTIONS: usize = 8;
pub(crate) const MAX_OPEN_TURN_ROWS: i64 = (1 + MAX_REPLY_CHUNKS + 2 * MAX_INTERACTIONS) as i64;
const TURN_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) struct Adapter {
    child: Child,
    io: BufReader<Socket>,
    next_id: u64,
    pub(crate) native_id: String,
}

pub(crate) enum PromptEvent<'a> {
    Text(&'a str),
    Permission(&'a Value),
    Elicitation(&'a Value),
}

pub(crate) struct PromptOutcome {
    pub(crate) reason: &'static str,
    pub(crate) reusable: bool,
}

#[derive(Default)]
pub(crate) struct Turn(Mutex<TurnState>);

#[derive(Default)]
enum TurnState {
    #[default]
    Ready,
    Running,
    Cancelled,
    Finished,
}

impl Turn {
    pub(crate) fn cancel(&self, mut stream: &UnixStream, session_id: &str) -> bool {
        let mut state = self.0.lock().unwrap();
        match *state {
            TurnState::Finished => return false,
            TurnState::Running => {
                let mut frame = json!({
                    "jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":session_id},
                })
                .to_string();
                frame.push('\n');
                if stream
                    .set_write_timeout(Some(TURN_WRITE_TIMEOUT))
                    .and_then(|_| stream.write_all(frame.as_bytes()))
                    .is_err()
                {
                    let _ = stream.shutdown(Shutdown::Both);
                    eprintln!("ap-host: Claude ACP cancel write failed");
                }
            }
            TurnState::Ready | TurnState::Cancelled => {}
        }
        *state = TurnState::Cancelled;
        true
    }

    pub(crate) fn finish(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        matches!(
            std::mem::replace(&mut *state, TurnState::Finished),
            TurnState::Cancelled
        )
    }

    fn write_prompt(&self, socket: &mut Socket, frame: &mut Vec<u8>) -> Result<bool, String> {
        let mut state = self.0.lock().unwrap();
        if matches!(*state, TurnState::Cancelled) {
            return Ok(false);
        }
        socket.write_frame(frame, TURN_WRITE_TIMEOUT)?;
        *state = TurnState::Running;
        Ok(true)
    }

    fn write_reply(&self, socket: &mut Socket, frame: &mut Vec<u8>) -> Result<(), String> {
        // A cancel and an ACP response share the stream and must each be written as one frame.
        let _state = self.0.lock().unwrap();
        socket.write_frame(frame, TURN_WRITE_TIMEOUT)
    }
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
            json!({"protocolVersion":1,"clientCapabilities":{"elicitation":{"form":{}}}}),
            None,
            None,
            |_| Ok(None),
        )?;
        if initialized["protocolVersion"].as_u64() != Some(1) {
            return Err("invalid Claude ACP protocol version".into());
        }
        let mut params = json!({"cwd":cwd,"mcpServers":[]});
        adapter.native_id = if resume.is_empty() {
            let result = adapter.call("session/new", params, Some(&mut session), None, |_| {
                Ok(None)
            })?;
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
            adapter.call("session/load", params, Some(&mut session), None, |_| {
                Ok(None)
            })?;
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
        turn: &Turn,
        mut emit: impl FnMut(PromptEvent<'_>) -> Result<Option<Value>, String>,
    ) -> Result<PromptOutcome, String> {
        self.io.get_mut().deadline = Instant::now() + PROMPT_TIMEOUT;
        let session_id = self.native_id.clone();
        let mut bytes = 0;
        let mut chunks = 0;
        let mut interactions = 0;
        let result = self.call(
            "session/prompt",
            json!({"sessionId":session_id,"prompt":[{"type":"text","text":text}]}),
            None,
            Some(turn),
            |frame| {
                let params = &frame["params"];
                if frame.get("id").is_some() {
                    if params["sessionId"].as_str() != Some(session_id.as_str())
                        || interactions == MAX_INTERACTIONS
                    {
                        return Err("unexpected Claude ACP request".into());
                    }
                    interactions += 1;
                    return match frame["method"].as_str() {
                        Some("session/request_permission") => emit(PromptEvent::Permission(params)),
                        Some("elicitation/create") => emit(PromptEvent::Elicitation(params)),
                        _ => Err("unexpected Claude ACP request".into()),
                    };
                }
                let update = &params["update"];
                let content = &update["content"];
                if frame["method"] == "session/update"
                    && params["sessionId"].as_str() == Some(session_id.as_str())
                    && update["sessionUpdate"] == "agent_message_chunk"
                    && content["type"] == "text"
                {
                    let chunk = content["text"].as_str().ok_or("invalid Claude ACP text")?;
                    if chunk.is_empty() {
                        return Ok(None);
                    }
                    if chunk.len() > MAX_REPLY_TEXT - bytes || chunks == MAX_REPLY_CHUNKS {
                        return Err("Claude ACP reply exceeds the text limit".into());
                    }
                    bytes += chunk.len();
                    chunks += 1;
                    emit(PromptEvent::Text(chunk))?;
                }
                Ok(None)
            },
        );
        if turn.finish() {
            // Reuse only after the adapter confirms it applied the cancellation to this turn.
            return Ok(PromptOutcome {
                reason: "cancelled",
                reusable: result
                    .as_ref()
                    .is_ok_and(|reply| reply["stopReason"] == "cancelled"),
            });
        }
        let reason = match result?["stopReason"].as_str() {
            Some("end_turn") => "end_turn",
            Some("max_tokens") => "max_tokens",
            Some("max_turn_requests") => "max_turn_requests",
            Some("refusal") => "refusal",
            Some("cancelled") => "cancelled",
            _ => return Err("invalid Claude ACP stop reason".into()),
        };
        Ok(PromptOutcome {
            reason,
            reusable: true,
        })
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        rewrite: Option<&mut Session>,
        turn: Option<&Turn>,
        mut notify: impl FnMut(&Value) -> Result<Option<Value>, String>,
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
        let socket = self.io.get_mut();
        if let Some(turn) = turn {
            if !turn.write_prompt(socket, &mut frame)? {
                return Ok(json!({"stopReason":"cancelled"}));
            }
        } else {
            socket.write_frame(&mut frame, START_TIMEOUT)?;
        }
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
            if frame.get("method").is_some() {
                if let Some(request_id) = frame.get("id") {
                    if !(request_id.is_i64() || request_id.is_u64() || request_id.is_string()) {
                        return Err("invalid Claude ACP request ID".into());
                    }
                    let waiting = Instant::now();
                    let result = notify(&frame)?.ok_or("unexpected Claude ACP request")?;
                    // Time waiting for the person does not spend the adapter's execution budget.
                    let socket = self.io.get_mut();
                    socket.deadline += waiting.elapsed();
                    let mut reply = serde_json::to_vec(
                        &json!({"jsonrpc":"2.0","id":request_id,"result":result}),
                    )
                    .map_err(|e| e.to_string())?;
                    turn.ok_or("unexpected Claude ACP request outside a turn")?
                        .write_reply(socket, &mut reply)?;
                } else {
                    notify(&frame)?;
                }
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
    fn write_frame(&mut self, frame: &mut Vec<u8>, limit: Duration) -> Result<(), String> {
        frame.push(b'\n');
        self.stream
            .set_write_timeout(Some(
                self.remaining().map_err(|e| e.to_string())?.min(limit),
            ))
            .map_err(|e| e.to_string())?;
        self.stream.write_all(frame).map_err(|e| e.to_string())
    }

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
