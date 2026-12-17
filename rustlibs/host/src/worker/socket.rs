use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::net::{Shutdown, TcpStream};
use terminal::Session;
use tungstenite::{
    protocol::{Role, WebSocketConfig},
    Message, WebSocket,
};

// A reader may send automatic pong frames. Serialize each complete frame with output.
struct Half<R> {
    reader: R,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
}
impl<R: Read> Read for Half<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}
impl<R> Write for Half<R> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writer.lock().unwrap().write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.lock().unwrap().flush()
    }
}
type Reader = WebSocket<Half<Box<dyn Read + Send>>>;
type Writer = WebSocket<Half<io::Empty>>;
pub(in crate::gateway) struct Socket {
    reader: Reader,
    writer: Writer,
    control: TcpStream,
}
fn upgrade(req: Request, trace: Option<&mut crate::gateway::http::Trace>) -> Result<Socket> {
    let key = header(&req, "Sec-WebSocket-Key");
    if !header(&req, "Upgrade").eq_ignore_ascii_case("websocket")
        || !header(&req, "Connection")
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        || header(&req, "Sec-WebSocket-Version") != "13"
        || key.len() != 24
        || !STANDARD.decode(key).is_ok_and(|bytes| bytes.len() == 16)
    {
        if let Some(trace) = trace {
            req.respond(
                trace.prepare(Response::from_string("Bad Request\n").with_status_code(400)),
            )?;
        } else {
            fail(req, 400, "Bad Request");
        }
        return Err("invalid WebSocket request".into());
    }
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let control = req.upgrade_socket()?;
    control.set_read_timeout(Some(Duration::from_secs(45)))?;
    control.set_write_timeout(Some(Duration::from_secs(5)))?;
    control.set_nodelay(true)?;
    let response = Response::empty(101)
        .with_header(tiny_http::Header::from_bytes("Sec-WebSocket-Accept", accept).unwrap());
    let (reader, writer) = match trace {
        Some(trace) => req.upgrade_split("websocket", trace.prepare(response))?,
        None => req.upgrade_split("websocket", response)?,
    };
    let writer = Arc::new(Mutex::new(writer));
    let config = WebSocketConfig::default()
        .max_message_size(Some(CHUNK))
        .max_frame_size(Some(CHUNK))
        .write_buffer_size(0);
    Ok(Socket {
        control,
        reader: WebSocket::from_raw_socket(
            Half {
                reader,
                writer: writer.clone(),
            },
            Role::Server,
            Some(config),
        ),
        writer: WebSocket::from_raw_socket(
            Half {
                reader: io::empty(),
                writer,
            },
            Role::Server,
            Some(config),
        ),
    })
}

pub(super) fn attach(req: Request, s: Arc<Session>) {
    let local = header(&req, "X-Agentpack-Local-Terminal") == "1";
    let since = query(req.url(), "since")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let Some((id, start, replay)) = s.output.lock().unwrap().attach(local, since) else {
        fail(req, 409, "terminal cannot accept another attachment");
        return;
    };
    thread::spawn(move || {
        if let Ok(Socket {
            reader,
            mut writer,
            control,
        }) = upgrade(req, None)
        {
            s.output.lock().unwrap().attached = true;
            let (send, recv) = std::sync::mpsc::sync_channel(8);
            let input = s.clone();
            thread::spawn(move || {
                read_input(reader, &input, id, local, send);
                input.changed.notify_all();
            });
            let _ = stream(&mut writer, &s, id, start, replay, recv);
            let _ = control.shutdown(Shutdown::Both);
        }
        s.output.lock().unwrap().detach(id);
        s.changed.notify_all();
    });
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    action: String,
    #[serde(default)]
    rows: u16,
    #[serde(default)]
    columns: u16,
}
fn read_input(
    mut reader: Reader,
    s: &Session,
    id: u64,
    local: bool,
    send: std::sync::mpsc::SyncSender<&'static str>,
) {
    while let Ok(frame) = reader.read() {
        let error = match frame {
            Message::Binary(data) => match s.input(Some(id), &data) {
                Ok(()) => continue,
                Err("terminal session has ended") => "terminal session has ended",
                Err(_) => "terminal operation failed",
            },
            Message::Text(data) => {
                let Ok(c) = serde_json::from_str::<Control>(&data) else {
                    return;
                };
                if c.action != "resize" {
                    return;
                }
                let mut out = s.output.lock().unwrap();
                if !out.active(id) {
                    return;
                }
                if !terminal::valid_size(c.rows, c.columns) {
                    "terminal operation failed"
                } else if out.exit.is_some() {
                    "terminal session has ended"
                } else if !local && !(s.shell && out.responder() == Some(id)) {
                    "only the local terminal may resize the shared grid"
                } else if s.pty.resize(c.rows, c.columns).is_err() {
                    "terminal operation failed"
                } else {
                    out.rows = c.rows;
                    out.columns = c.columns;
                    ""
                }
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return,
        };
        if send.try_send(error).is_err() {
            return;
        }
        s.changed.notify_all();
    }
}
fn stream(
    writer: &mut Writer,
    s: &Session,
    id: u64,
    start: u64,
    replay: Vec<u8>,
    recv: std::sync::mpsc::Receiver<&'static str>,
) -> Result<()> {
    use std::sync::mpsc::TryRecvError;
    let mut state = s.state(&s.output.lock().unwrap());
    let end = start + replay.len() as u64;
    let notice = |kind: &str, offset: u64| {
        let mut n = json!({"type":kind,"attachment":id,"state":state});
        if offset != 0 {
            n["offset"] = json!(offset);
        }
        Message::text(n.to_string())
    };
    writer.send(notice("attached", start))?;
    if !replay.is_empty() {
        writer.send(Message::binary(replay))?;
    }
    writer.send(notice("replay_complete", end))?;
    let mut ping = Instant::now();
    loop {
        let mut out = s.output.lock().unwrap();
        let data = out.drain(id);
        let current = s.state(&out);
        let ended = out.exit.is_some() || data.is_none();
        let mut message = json!({"type":"state","state":current});
        if ended {
            message["type"] = json!("ended");
            if data.is_none() {
                message["error"] =
                    json!("terminal observer fell behind; reconnect to recover available history");
            }
        }
        let mut update = ended || current != state;
        match recv.try_recv() {
            Err(TryRecvError::Disconnected) => return Ok(()),
            Ok(error) if !ended => {
                update = true;
                if !error.is_empty() {
                    message["type"] = json!("error");
                    message["error"] = json!(error);
                }
            }
            _ => {}
        }
        let ping_due = ping.elapsed() >= Duration::from_secs(15);
        let data = data.unwrap_or_default();
        if data.is_empty() && !update && !ping_due {
            drop(
                s.changed
                    .wait_timeout(out, Duration::from_millis(100))
                    .unwrap(),
            );
            continue;
        }
        drop(out);
        if !data.is_empty() {
            writer.send(Message::binary(data))?;
        }
        if update {
            writer.send(Message::text(message.to_string()))?;
            state = current;
        }
        if ended {
            return Ok(());
        }
        if ping_due {
            writer.send(Message::Ping(Default::default()))?;
            ping = Instant::now();
        }
    }
}

pub(super) fn connect(worker: &WorkerRecord, since: u64) -> Result<Socket> {
    use tungstenite::client::IntoClientRequest;
    let mut request =
        format!("ws://{}/attach?since={since}", worker.address).into_client_request()?;
    request.headers_mut().insert(
        "Authorization",
        format!("Bearer {}", worker.secret).parse()?,
    );
    dial(worker.address, request)
}

pub(in crate::gateway) fn dial(
    address: std::net::SocketAddr,
    request: tungstenite::http::Request<()>,
) -> Result<Socket> {
    let control = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    control.set_read_timeout(Some(Duration::from_secs(5)))?;
    control.set_write_timeout(Some(Duration::from_secs(5)))?;
    control.set_nodelay(true)?;
    let writer: Arc<Mutex<Box<dyn Write + Send>>> =
        Arc::new(Mutex::new(Box::new(control.try_clone()?)));
    let stream = Half {
        reader: Box::new(control.try_clone()?) as Box<dyn Read + Send>,
        writer: writer.clone(),
    };
    let limit = output::REPLAY + 4096;
    let config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let (reader, _) = tungstenite::client::client_with_config(request, stream, Some(config))
        .map_err(|_| "worker handshake failed")?;
    control.set_read_timeout(Some(Duration::from_secs(45)))?;
    let writer = WebSocket::from_raw_socket(
        Half {
            reader: io::empty(),
            writer,
        },
        Role::Client,
        None,
    );
    Ok(Socket {
        reader,
        writer,
        control,
    })
}
fn copy(mut reader: Reader, mut writer: Writer) -> Result<()> {
    loop {
        match reader.read()? {
            Message::Text(text) => writer.send(Message::Text(text))?,
            Message::Binary(bytes) => {
                for chunk in bytes.chunks(CHUNK) {
                    writer.send(Message::binary(chunk.to_vec()))?;
                }
            }
            Message::Ping(_) => {
                reader.flush()?;
                writer.send(Message::Ping(Default::default()))?;
            }
            Message::Pong(_) => (),
            _ => return Ok(()),
        }
    }
}
fn still_authorized(
    hash: Option<&[u8; 33]>,
    peer: Option<&crate::gateway::mesh::Identity>,
) -> Result<bool> {
    if hash.is_none() && peer.is_none() {
        return Ok(true);
    }
    let library = libraries::load_pinned("db")?;
    let mut db = state::open_plain_read_only(
        &library,
        &crate::gateway::lifecycle::home()?.join("state.db"),
    )?;
    if let Some(peer) = peer {
        return Ok(peer.account(&mut db).is_ok() && peer.still_allowed(&mut db));
    }
    Ok(
        crate::gateway::browser_auth::authenticate(&mut db, hash.unwrap(), state::now_ms()?)?
            .is_some(),
    )
}
pub(in crate::gateway) fn relay(
    request: crate::gateway::Request,
    worker: Socket,
    hash: Option<[u8; 33]>,
    peer: Option<crate::gateway::mesh::Identity>,
) -> Result<()> {
    let (mut trace, raw) = request.into_upgrade();
    let browser = upgrade(raw, Some(&mut trace))?;
    let (done, wait) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        let closed = done.clone();
        scope.spawn(move || {
            let _ = copy(browser.reader, worker.writer);
            let _ = closed.send(());
        });
        scope.spawn(move || {
            let _ = copy(worker.reader, browser.writer);
            let _ = done.send(());
        });
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            wait.recv_timeout(Duration::from_secs(30))
        {
            if !still_authorized(hash.as_ref(), peer.as_ref()).unwrap_or(false) {
                break;
            }
        }
        let _ = worker.control.shutdown(Shutdown::Both);
        let _ = browser.control.shutdown(Shutdown::Both);
    });
    Ok(())
}
