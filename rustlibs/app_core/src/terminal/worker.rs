use super::{
    FRAME_BYTES, GridSize, Key, Modifiers, TermDamage, Terminal, TerminalError, TerminalStatus,
    wire,
};
use crate::conversation::Wake;
use std::{
    io,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use alacritty_terminal::grid::Scroll;
use tungstenite::Message;

const INPUT_MESSAGES: usize = 8;
const PASTE_BYTES: usize = FRAME_BYTES - 12;

enum Input {
    Key(Key, Modifiers),
    Text(Box<[u8]>, bool),
    Scroll(i32, (u16, u16), Modifiers),
    Resize(GridSize),
}

pub struct TermWorker {
    input: SyncSender<Input>,
    damage: Receiver<TermDamage>,
    recycle: SyncSender<TermDamage>,
}

impl TermWorker {
    pub fn spawn(id: u64, target: wire::TerminalTarget, wake: Wake) -> io::Result<Self> {
        let (input, commands) = mpsc::sync_channel(INPUT_MESSAGES);
        let (updates, damage) = mpsc::sync_channel(1);
        let (recycle, returned) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("ap-terminal".into())
            .spawn(move || {
                let mut worker = Worker {
                    terminal: Terminal::new(GridSize::DEFAULT),
                    buffer: Some(TermDamage {
                        id,
                        ..TermDamage::default()
                    }),
                    updates,
                    returned,
                    wake,
                    status: TerminalStatus::Connecting,
                    dirty: true,
                };
                worker.run(&target, commands);
            })?;
        Ok(Self {
            input,
            damage,
            recycle,
        })
    }

    pub fn try_damage(&self) -> Option<TermDamage> {
        self.damage.try_recv().ok()
    }

    pub fn recycle(&self, damage: TermDamage) {
        let _ = self.recycle.try_send(damage);
    }

    pub fn key(&self, key: Key, mods: Modifiers) -> Result<(), TerminalError> {
        self.send(Input::Key(key, mods))
    }

    pub fn text(&self, text: &str, paste: bool) -> Result<(), TerminalError> {
        if text.len() > PASTE_BYTES {
            return Err(TerminalError::InputFull);
        }
        self.send(Input::Text(text.as_bytes().into(), paste))
    }

    pub fn scroll(&self, lines: i32, cell: (u16, u16), mods: Modifiers) -> Result<(), TerminalError> {
        self.send(Input::Scroll(lines, cell, mods))
    }

    pub fn resize(&self, size: GridSize) -> Result<(), TerminalError> {
        self.send(Input::Resize(size))
    }

    fn send(&self, input: Input) -> Result<(), TerminalError> {
        self.input.try_send(input).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => TerminalError::InputFull,
            mpsc::TrySendError::Disconnected(_) => TerminalError::Unavailable,
        })
    }
}

struct Worker {
    terminal: Terminal,
    buffer: Option<TermDamage>,
    updates: SyncSender<TermDamage>,
    returned: Receiver<TermDamage>,
    wake: Wake,
    dirty: bool,
    status: TerminalStatus,
}

impl Worker {
    fn set_status(&mut self, status: TerminalStatus) {
        self.dirty |= self.status != status;
        self.status = status;
    }

    fn publish(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(mut damage) = self.buffer.take().or_else(|| self.returned.try_recv().ok()) else {
            return;
        };
        damage.status = self.status;
        self.terminal.copy_damage(&mut damage);
        match self.updates.try_send(damage) {
            Ok(()) => {
                self.terminal.term.reset_damage();
                self.dirty = false;
                (self.wake)();
            }
            Err(mpsc::TrySendError::Full(damage)) => self.buffer = Some(damage),
            Err(mpsc::TrySendError::Disconnected(_)) => (),
        }
    }

    fn run(&mut self, target: &wire::TerminalTarget, commands: Receiver<Input>) {
        self.publish();
        let mut position = 0;
        let mut desired_size = None;
        let mut result = self.read(target, &commands, &mut position, &mut desired_size);
        if result == Err(TerminalError::Connect) && position > 0 {
            self.set_status(TerminalStatus::Reconnecting);
            self.publish();
            result = self.read(target, &commands, &mut position, &mut desired_size);
        }
        match result {
            Ok(false) => return,
            Ok(true) => self.set_status(TerminalStatus::Exited),
            Err(error) => self.set_status(TerminalStatus::Failed(error)),
        }
        self.publish_after_recycle();
        if self.status == TerminalStatus::Exited {
            while let Ok(command) = commands.recv() {
                if let Input::Scroll(lines, _, _) = command {
                    self.dirty |= self.terminal.scroll(Scroll::Delta(lines));
                    if self.dirty {
                        self.publish_after_recycle();
                    }
                }
            }
        }
    }

    fn publish_after_recycle(&mut self) {
        // If the previous update is still in use, publish when its buffer comes back.
        if self.buffer.is_none() {
            self.buffer = self.returned.recv().ok();
        }
        self.publish();
    }

    fn read(
        &mut self,
        target: &wire::TerminalTarget,
        commands: &Receiver<Input>,
        position: &mut u64,
        desired_size: &mut Option<GridSize>,
    ) -> Result<bool, TerminalError> {
        let mut socket = target.connect(*position)?;
        let replay_deadline = Instant::now() + Duration::from_secs(30);
        let (mut attached, mut replayed, mut can_resize) = (0, false, false);
        let mut out = Vec::with_capacity(FRAME_BYTES);
        let mut sent_size = None;
        loop {
            self.publish();
            if !replayed && Instant::now() >= replay_deadline {
                return Err(TerminalError::Protocol);
            }
            for _ in 0..INPUT_MESSAGES {
                let command = match commands.try_recv() {
                    Ok(command) => command,
                    Err(TryRecvError::Disconnected) => return Ok(false),
                    Err(TryRecvError::Empty) => break,
                };
                out.clear();
                let writable = self.status == TerminalStatus::Ready;
                let typed = matches!(command, Input::Key(..) | Input::Text(..));
                match command {
                    Input::Scroll(lines, cell, mods) => {
                        self.dirty |= self.terminal.wheel(lines, cell, mods, writable, &mut out);
                    }
                    Input::Resize(size) => *desired_size = Some(size),
                    Input::Key(key, mods) if writable => self.terminal.encode_key(key, mods, &mut out),
                    Input::Text(text, true) if writable => self.terminal.encode_paste(&text, &mut out),
                    Input::Text(text, false) if writable => out.extend_from_slice(&text),
                    _ => (),
                }
                if typed && !out.is_empty() {
                    self.dirty |= self.terminal.scroll(Scroll::Bottom);
                }
                send_bytes(&mut socket, &out)?;
            }
            if can_resize && replayed {
                if let Some(size) = desired_size.filter(|size| Some(*size) != sent_size)
                {
                    if size != self.terminal.size {
                        socket
                            .send(wire::resize(size))
                            .map_err(|_| TerminalError::Connect)?;
                    }
                    sent_size = Some(size);
                }
            }
            match socket.read() {
                Ok(Message::Binary(data)) => {
                    self.terminal.ingest(&data);
                    *position = position.saturating_add(data.len() as u64);
                    self.dirty = true;
                    out.clear();
                    self.terminal.take_replies(&mut out);
                    if can_resize && replayed {
                        send_bytes(&mut socket, &out)?;
                    }
                }
                Ok(Message::Text(data)) => {
                    let notice: wire::Notice =
                        serde_json::from_slice(data.as_bytes()).map_err(|_| TerminalError::Protocol)?;
                    if notice.attachment != 0 {
                        attached = notice.attachment;
                    }
                    if notice.kind == "attached" {
                        if *position != 0 && notice.offset != *position {
                            self.terminal = Terminal::new(self.terminal.size);
                            self.dirty = true;
                        }
                        *position = notice.offset;
                    }
                    replayed |= notice.kind == "replay_complete";
                    if let Some(state) = notice.state {
                        if let Some(size) = GridSize::new(state.columns.max(2), state.rows) {
                            self.dirty |= self.terminal.size != size;
                            self.terminal.resize(size);
                        }
                        let responder = state.shared_input
                            && attached != 0
                            && state.responder == Some(attached);
                        if !responder {
                            sent_size = None;
                        }
                        can_resize = responder;
                        let status = if !replayed {
                            self.status
                        } else if !state.running {
                            TerminalStatus::Exited
                        } else if state.shared_input {
                            TerminalStatus::Ready
                        } else {
                            TerminalStatus::ReadOnly
                        };
                        self.set_status(status);
                    }
                    if notice.error.is_some() {
                        return Err(TerminalError::Protocol);
                    }
                    if notice.kind == "ended" {
                        return Ok(true);
                    }
                }
                Ok(Message::Ping(_)) => socket.flush().map_err(|_| TerminalError::Connect)?,
                Ok(Message::Close(_)) if self.status == TerminalStatus::Exited => return Ok(true),
                Ok(Message::Close(_)) => return Err(TerminalError::Connect),
                Ok(_) => (),
                Err(error) if wire::idle(&error) => (),
                Err(_) => return Err(TerminalError::Connect),
            }
        }
    }
}

fn send_bytes(socket: &mut wire::Socket, bytes: &[u8]) -> Result<(), TerminalError> {
    if !bytes.is_empty() {
        socket
            .send(Message::binary(bytes.to_vec()))
            .map_err(|_| TerminalError::Connect)?;
    }
    Ok(())
}

#[test]
fn terminal_stalled_viewer_reuses_one_snapshot_and_catches_up() {
    use alacritty_terminal::grid::Dimensions;

    let (updates, receive) = mpsc::sync_channel(1);
    let (recycle, returned) = mpsc::sync_channel(1);
    let mut worker = Worker {
        terminal: Terminal::new(GridSize::DEFAULT),
        buffer: Some(TermDamage::default()),
        updates,
        returned,
        wake: std::sync::Arc::new(|| {}),
        dirty: true,
        status: TerminalStatus::Ready,
    };
    worker.publish();
    let original = receive.try_recv().unwrap();
    let cells = original.cells.capacity();
    let rows = original.rows.capacity();
    for _ in 0..12_000 {
        worker.terminal.ingest(b"redraw\r\n");
        worker.dirty = true;
        worker.publish();
    }
    assert!(matches!(receive.try_recv(), Err(TryRecvError::Empty)));
    assert!(worker.terminal.term.history_size() <= super::MAX_SCROLLBACK);
    worker.terminal.ingest(b"done");
    recycle.try_send(original).ok().unwrap();
    worker.publish();
    let latest = receive.try_recv().unwrap();
    assert_eq!(latest.cells.capacity(), cells);
    assert_eq!(latest.rows.capacity(), rows);
    assert!(
        latest
            .rows()
            .last()
            .unwrap()
            .1
            .iter()
            .take(4)
            .map(|c| c.ch)
            .eq("done".chars())
    );
}

#[test]
fn terminal_loopback_replays_output_before_accepting_input() {
    use std::net::TcpListener;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        let state = serde_json::json!({"shared_input":true,"running":true,"responder":1,"rows":24,"columns":80});
        socket
            .send(Message::text(
                serde_json::json!({"type":"attached","attachment":1,"state":state}).to_string(),
            ))
            .unwrap();
        socket.send(Message::binary(b"fixture$ ".to_vec())).unwrap();
        socket
            .send(Message::text(
                serde_json::json!({"type":"replay_complete","state":state}).to_string(),
            ))
            .unwrap();
        let mut saw_resize = false;
        let mut saw_input = false;
        for _ in 0..2 {
            match socket.read().unwrap() {
                Message::Text(resize) => {
                    let resize: serde_json::Value = serde_json::from_str(&resize).unwrap();
                    assert_eq!(
                        resize,
                        serde_json::json!({"action":"resize","rows":30,"columns":100})
                    );
                    saw_resize = true;
                }
                Message::Binary(bytes) => {
                    assert_eq!(bytes.as_ref(), b"\r");
                    saw_input = true;
                }
                _ => panic!("expected a terminal input or resize"),
            }
        }
        assert!(saw_resize && saw_input);
        drop(socket);

        let (stream, _) = server.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut socket = tungstenite::accept_hdr(
            stream,
            |request: &tungstenite::handshake::server::Request, reply| {
                assert_eq!(request.uri().query(), Some("since=9"));
                Ok(reply)
            },
        ).unwrap();
        socket.send(Message::text(serde_json::json!({
            "type":"attached", "attachment":1, "offset":9, "state":state
        }).to_string())).unwrap();
        socket.send(Message::binary(b"resumed".to_vec())).unwrap();
        socket.send(Message::text(serde_json::json!({
            "type":"replay_complete", "state":state
        }).to_string())).unwrap();
        let resize = socket.read().unwrap().into_text().unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&resize).unwrap(),
            serde_json::json!({"action":"resize","rows":30,"columns":100}));
        socket.send(Message::text(r#"{"type":"ended"}"#)).unwrap();
    });
    let target = wire::TerminalTarget::new(&origin, "fixture", None, "synthetic").unwrap();
    let worker = TermWorker::spawn(1, target, std::sync::Arc::new(|| {})).unwrap();
    let mut prompt = false;
    loop {
        let damage = worker.damage.recv_timeout(Duration::from_secs(2)).unwrap();
        prompt |= damage
            .rows()
            .any(|(_, cells)| cells.iter().take(9).map(|c| c.ch).eq("fixture$ ".chars()));
        let status = damage.status;
        worker.recycle(damage);
        if status == TerminalStatus::Ready {
            break;
        }
        assert_eq!(status, TerminalStatus::Connecting);
    }
    assert!(prompt);
    worker.resize(GridSize::new(100, 30).unwrap()).unwrap();
    worker.key(Key::Enter, Modifiers::default()).unwrap();
    let mut resumed = false;
    loop {
        let damage = worker.damage.recv_timeout(Duration::from_secs(3)).unwrap();
        resumed |= damage.rows().any(|(_, cells)| {
            cells.iter().take(16).map(|c| c.ch).eq("fixture$ resumed".chars())
        });
        let exited = damage.status == TerminalStatus::Exited;
        worker.recycle(damage);
        if exited {
            break;
        }
    }
    assert!(resumed);
    peer.join().unwrap();
}

#[test]
fn terminal_worker_returns_to_live_tail_on_input_and_preserves_exited_history() {
    use std::{net::TcpListener, sync::Arc};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        socket.send(Message::text(r#"{"type":"attached","attachment":1}"#)).unwrap();
        socket.send(Message::binary(b"old\r\n".repeat(30))).unwrap();
        socket.send(Message::binary(b"live".to_vec())).unwrap();
        socket.send(Message::text(r#"{"type":"replay_complete","state":{"shared_input":true,"running":true,"responder":1,"rows":24,"columns":80}}"#)).unwrap();
        assert_eq!(socket.read().unwrap().into_data().as_ref(), b"x");
        socket.send(Message::text(r#"{"type":"ended"}"#)).unwrap();
    });
    let target = wire::TerminalTarget::new(&origin, "fixture", None, "synthetic").unwrap();
    let worker = TermWorker::spawn(1, target, Arc::new(|| {})).unwrap();
    let mods = Modifiers::default();
    let read = |wanted| loop {
        let damage = worker.damage.recv_timeout(Duration::from_secs(2)).unwrap();
        if damage.status == wanted {
            break damage;
        }
        worker.recycle(damage);
    };
    worker.recycle(read(TerminalStatus::Ready));
    worker.scroll(30, (0, 0), mods).unwrap();
    let history = read(TerminalStatus::Ready);
    assert!(history.cursor.is_none());
    worker.recycle(history);
    worker.key(Key::Character('x'), mods).unwrap();
    let tail = read(TerminalStatus::Exited);
    assert_eq!(tail.cursor, Some((4, 23)));
    worker.recycle(tail);
    worker.scroll(30, (0, 0), mods).unwrap();
    let history = read(TerminalStatus::Exited);
    assert!(history.cursor.is_none());
    worker.recycle(history);
    peer.join().unwrap();
}
