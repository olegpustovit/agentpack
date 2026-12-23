use crate::network::{ChatKey, Command, NetWorker};
use app_core::auth::Auth;
use app_core::client::{Client, Error, ErrorKind};
use app_core::conversation::Wake;
use app_core::store::{SessionRow, Store};
use app_core::terminal::{GridSize, Key, Modifiers, ShellPlace, TermWorker, TerminalError, TerminalStatus};
use app_ui::{
    Route,
    shell::Shell,
    terminal::{PanelIntent, TerminalPane, clipboard_shortcut, committed_text},
};
use pxui::{Event, KeyCode, Ui};

pub(super) enum Request {
    Attach(ChatKey),
    Discover(ChatKey),
    Existing(SessionRow),
    Child(ChatKey, ShellPlace),
    Promote(SessionRow),
    Close(SessionRow),
}

pub(super) enum Reply {
    Attached(TermWorker, Option<SessionRow>),
    Children(Vec<SessionRow>, TermWorker),
    Promoted(SessionRow),
    Closed(Box<str>),
}

impl Request {
    pub fn run(self, client: &mut Client, tag: u64, wake: Wake) -> Result<Reply, Error> {
        let (key, child) = match self {
            Self::Attach(key) => (key, None),
            Self::Discover(parent) => {
                let mut shells = client.child_shells(&parent.node, &parent.session)?;
                if shells.is_empty() {
                    shells.push(client.open_child_shell(&parent.node, &parent.session, ShellPlace::Chat)?);
                }
                let child = preferred(&shells).ok_or(ErrorKind::InvalidResponse)?;
                let worker = attach(client, &ChatKey::from_row(child), tag, wake)?;
                return Ok(Reply::Children(shells, worker));
            }
            Self::Existing(row) => (ChatKey::from_row(&row), Some(row)),
            Self::Child(parent, place) => {
                let child = client.open_child_shell(&parent.node, &parent.session, place)?;
                (ChatKey::from_row(&child), Some(child))
            }
            Self::Promote(mut child) => {
                client.promote_child_shell(&child.node_id, &child.id)?;
                child.parent_id = "".into();
                child.running = true;
                return Ok(Reply::Promoted(child));
            }
            Self::Close(child) => {
                client.stop_session(&child.node_id, &child.id)?;
                return Ok(Reply::Closed(child.id));
            }
        };
        Ok(Reply::Attached(attach(client, &key, tag, wake)?, child))
    }
}

fn preferred(rows: &[SessionRow]) -> Option<&SessionRow> {
    rows.iter()
        .find(|row| row.running && row.ended_at.is_none())
        .or_else(|| rows.first())
}

fn attach(client: &Client, key: &ChatKey, tag: u64, wake: Wake) -> Result<TermWorker, Error> {
    let target = client.terminal_target(&key.node, &key.session)?;
    TermWorker::spawn(tag, target, wake).map_err(|_| ErrorKind::Unreachable.into())
}

pub(super) struct LiveTerminal {
    wake: Wake,
    route: Option<ChatKey>,
    child: Option<SessionRow>,
    children: Vec<SessionRow>,
    worker: Option<TermWorker>,
    grid: Option<GridSize>,
    tag: u64,
    in_flight: bool,
    status: TerminalStatus,
}

impl LiveTerminal {
    pub fn new(wake: Wake) -> Self {
        Self {
            wake,
            route: None,
            child: None,
            children: Vec::new(),
            worker: None,
            grid: None,
            tag: 0,
            in_flight: false,
            status: TerminalStatus::Connecting,
        }
    }

    pub fn sync(&mut self, store: &Store, shell: &mut Shell, net: &NetWorker) {
        let session = match &shell.route {
            Route::Session { machine, id, .. } if store.auth == Auth::SignedIn => store
                .sessions
                .iter()
                .find(|row| row.id == *id && row.node_id == *machine),
            _ => None,
        };
        if !shell.terminal.take_reconnect()
            && self.route.as_ref().map(|key| (&key.node, &key.session)) == session.map(|row| (&row.node_id, &row.id))
        {
            return;
        }
        self.tag = self.tag.wrapping_add(1);
        self.in_flight = false;
        self.worker = None;
        self.child = None;
        self.children.clear();
        self.grid = None;
        self.route = session.map(ChatKey::from_row);
        self.status = TerminalStatus::Connecting;
        shell.terminal.set_live_status(None);
        if let Some(row) = session.filter(|row| row.transport.as_ref() != "acp") {
            if row.reachable && self.enqueue(net, Request::Attach(ChatKey::from_row(row))) {
                shell
                    .terminal
                    .set_live_status(Some(TerminalStatus::Connecting));
            } else {
                self.status = TerminalStatus::Failed(TerminalError::Unavailable);
                shell.terminal.set_live_status(Some(self.status));
            }
        }
    }

    fn enqueue(&mut self, net: &NetWorker, request: Request) -> bool {
        if self.in_flight {
            return false;
        }
        let tag = self.tag.wrapping_add(1);
        if !net.command(Command::Terminal(tag, request, self.wake.clone())) {
            return false;
        }
        self.tag = tag;
        self.in_flight = true;
        true
    }

    pub fn intent(
        &mut self,
        intent: PanelIntent,
        store: &Store,
        net: &NetWorker,
        pane: &mut TerminalPane,
    ) -> Option<Error> {
        let key = self.route.as_ref()?;
        let selected = store
            .sessions
            .iter()
            .find(|row| row.id == key.session && row.node_id == key.node)?;
        let request = match intent {
            PanelIntent::Toggle
                if pane.open()
                    && selected.transport.as_ref() == "acp"
                    && self.worker.is_none()
                    && selected.closed_at.is_none()
                    && selected.archived_at.is_none() =>
            {
                if !selected.reachable {
                    self.status = TerminalStatus::Failed(TerminalError::Unavailable);
                    pane.set_live_status(Some(self.status));
                    return None;
                }
                Request::Discover(key.clone())
            }
            PanelIntent::Toggle => return None,
            PanelIntent::SelectChild(index) if selected.reachable => {
                Request::Existing(self.children.get(index)?.clone())
            }
            PanelIntent::CloseChild(index) if selected.reachable => {
                let child = self.children.get(index)?;
                if child.parent_id != selected.id || child.node_id != selected.node_id {
                    return Some(ErrorKind::InvalidResponse.into());
                }
                Request::Close(child.clone())
            }
            PanelIntent::OpenChild(place)
                if selected.transport.as_ref() == "acp"
                    && selected.reachable
                    && selected.archived_at.is_none()
                    && selected.closed_at.is_none() =>
            {
                Request::Child(key.clone(), place)
            }
            PanelIntent::OpenAsSession if self.status == TerminalStatus::Ready => {
                Request::Promote(self.child.clone()?)
            }
            PanelIntent::Retry if selected.reachable => match self.child.as_ref() {
                Some(child) => Request::Attach(ChatKey::from_row(child)),
                None if selected.transport.as_ref() == "acp" => Request::Discover(key.clone()),
                None => Request::Attach(key.clone()),
            },
            _ => return Some(ErrorKind::Unreachable.into()),
        };
        if self.in_flight {
            return None;
        }
        let attaching = !matches!(request, Request::Promote(_) | Request::Close(_));
        if !self.enqueue(net, request) {
            return Some(ErrorKind::Unreachable.into());
        }
        if attaching {
            self.worker = None;
            pane.clear_view();
            self.status = TerminalStatus::Connecting;
            pane.set_live_status(Some(self.status));
        }
        None
    }

    pub fn accept(
        &mut self,
        tag: u64,
        result: Result<Reply, Error>,
        store: &mut Store,
        shell: &mut Shell,
        net: &NetWorker,
    ) -> Option<Error> {
        if tag != self.tag {
            return None;
        }
        self.in_flight = false;
        match result {
            Ok(Reply::Attached(worker, child)) => {
                self.worker = Some(worker);
                if let Some(child) = child {
                    if !self.children.iter().any(|row| row.id == child.id) {
                        self.children.push(child.clone());
                    }
                    let selected = self.children.iter().position(|row| row.id == child.id);
                    shell.terminal.set_children(self.children.clone(), selected);
                    self.child = Some(child);
                }
                self.grid = None;
                shell.terminal.set_child(self.child.is_some());
            }
            Ok(Reply::Children(children, worker)) => {
                self.child = preferred(&children).cloned();
                self.worker = Some(worker);
                self.grid = None;
                shell.terminal.set_child(self.child.is_some());
                shell.terminal.set_children(
                    children.clone(),
                    self.child
                        .as_ref()
                        .and_then(|child| children.iter().position(|row| row.id == child.id)),
                );
                self.children = children;
            }
            Ok(Reply::Promoted(row)) => {
                let mut pane = std::mem::take(&mut shell.terminal);
                pane.set_child(false);
                pane.set_children(Vec::new(), None);
                let key = ChatKey::from_row(&row);
                self.child = None;
                self.children.clear();
                self.grid = None;
                self.route = Some(key.clone());
                store
                    .sessions
                    .retain(|other| other.id != row.id || other.node_id != row.node_id);
                store.sessions.insert(0, row);
                shell.build.invalidate();
                shell.navigate(Route::Session {
                    machine: key.node,
                    id: key.session,
                    filters: Default::default(),
                });
                shell.terminal = pane;
            }
            Ok(Reply::Closed(id)) => {
                let index = self.children.iter().position(|row| row.id == id)?;
                self.children.remove(index);
                if self.child.as_ref().is_some_and(|row| row.id == id) {
                    self.worker = None;
                    self.child = None;
                    self.grid = None;
                    shell.terminal.clear_view();
                    shell.terminal.set_child(false);
                    if let Some(next) = self.children.get(index.min(self.children.len().saturating_sub(1))) {
                        if !self.enqueue(net, Request::Existing(next.clone())) {
                            self.status = TerminalStatus::Failed(TerminalError::Unavailable);
                            shell.terminal.set_live_status(Some(self.status));
                            shell.terminal.set_children(self.children.clone(), None);
                            return Some(ErrorKind::Unreachable.into());
                        }
                        self.status = TerminalStatus::Connecting;
                        shell.terminal.set_live_status(Some(self.status));
                    } else {
                        shell.terminal.hide();
                    }
                }
                let active = self.child.as_ref().and_then(|row| self.children.iter().position(|child| child.id == row.id));
                shell.terminal.set_children(self.children.clone(), active);
            }
            Err(error) => {
                if self.worker.is_none() || self.status == TerminalStatus::Connecting {
                    self.status = TerminalStatus::Failed(match error.kind {
                        ErrorKind::NeedsUpdate => TerminalError::NeedsUpdate,
                        ErrorKind::SignedOut => TerminalError::SignedOut,
                        _ => TerminalError::Connect,
                    });
                    shell.terminal.set_live_status(Some(self.status));
                }
                return Some(error);
            }
        }
        None
    }

    pub fn damage(&mut self, ui: &mut Ui, pane: &mut TerminalPane) -> Result<bool, pxui::Error> {
        let Some(worker) = &self.worker else {
            return Ok(false);
        };
        let Some(damage) = worker.try_damage() else {
            return Ok(false);
        };
        self.status = damage.status;
        pane.set_live_status(Some(damage.status));
        let applied = pane.apply(ui, &damage);
        worker.recycle(damage);
        applied.map(|_| true)
    }

    pub fn frame_input(&mut self, ui: &mut Ui, pane: &mut TerminalPane) -> Result<(), TerminalError> {
        let Some(worker) = &self.worker else {
            return Ok(());
        };
        if matches!(self.status, TerminalStatus::Failed(_)) {
            return Ok(());
        }
        let size = (self.status != TerminalStatus::Exited).then(|| pane.grid(ui)).flatten();
        if let Some(size) = size.filter(|size| Some(*size) != self.grid) {
            worker.resize(size)?;
            self.grid = Some(size);
        }
        let mut mods = Modifiers {
            ctrl: ui.key_down(KeyCode::Ctrl),
            shift: ui.key_down(KeyCode::Shift),
            alt: ui.key_down(KeyCode::Alt),
        };
        if let Some((lines, cell)) = pane.scroll(ui) {
            worker.scroll(lines, cell, mods)?;
        }
        if self.status != TerminalStatus::Ready {
            return Ok(());
        }
        let mut control = pane.accessory_ctrl();
        let physical_ctrl = mods.ctrl;
        if let Some(key) = pane.take_accessory_key() {
            mods.ctrl |= std::mem::take(&mut control);
            worker.key(key, mods)?;
        }
        let meta = ui.key_down(KeyCode::Meta);
        let keys = pane.keys(ui);
        let committed = keys.iter().any(|event| committed_text(event).is_some());
        for event in keys {
            if let Some((text, paste)) = committed_text(event) {
                if let Some(key) = control_character(text, paste, control) {
                    worker.key(key, Modifiers { ctrl: true, ..mods })?;
                    control = false;
                } else if !text.is_empty() {
                    worker.text(text, paste)?;
                }
            } else if event.kind == Event::KEY_PRESSED && !meta && !pane.composing_keys() {
                if char::from_u32(event.code)
                    .is_some_and(|key| matches!(key, 'c' | 'v') && clipboard_shortcut(ui, key))
                {
                    continue;
                }
                if let Some(key) = terminal_key(event.code, Modifiers { ctrl: physical_ctrl, ..mods }, committed) {
                    mods.ctrl = physical_ctrl | std::mem::take(&mut control);
                    worker.key(key, mods)?;
                }
            }
        }
        if !control {
            pane.clear_accessory_ctrl();
        }
        Ok(())
    }
}

fn control_character(text: &str, paste: bool, ctrl: bool) -> Option<Key> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    (ctrl && !paste && ch.is_ascii() && chars.next().is_none()).then_some(Key::Character(ch))
}

fn terminal_key(code: u32, mods: Modifiers, committed: bool) -> Option<Key> {
    use input::Key as In;
    Some(match In::from_code(code)? {
        In::KeyChar(ch) if ch.is_control() || (ch == char::from(96) && mods.ctrl) => return None,
        In::KeyChar(ch) if !committed || mods.ctrl || mods.alt => Key::Character(if mods.shift {
            ch.to_ascii_uppercase()
        } else {
            ch
        }),
        In::Space if !committed || mods.ctrl || mods.alt => Key::Character(' '),
        In::ArrowUp => Key::Up,
        In::ArrowDown => Key::Down,
        In::ArrowRight => Key::Right,
        In::ArrowLeft => Key::Left,
        In::Home => Key::Home,
        In::End => Key::End,
        In::PageUp => Key::PageUp,
        In::PageDown => Key::PageDown,
        In::Insert => Key::Insert,
        In::Delete => Key::Delete,
        In::Enter => Key::Enter,
        In::Escape => Key::Escape,
        In::Tab => Key::Tab,
        In::Backspace => Key::Backspace,
        key @ (In::F1
        | In::F2
        | In::F3
        | In::F4
        | In::F5
        | In::F6
        | In::F7
        | In::F8
        | In::F9
        | In::F10
        | In::F11
        | In::F12) => Key::Function((key.code() - In::F1.code() + 1) as u8),
        _ => return None,
    })
}

#[test]
fn terminal_input_routes_control_and_avoids_duplicate_commits() {
    let ctrl = Modifiers {
        ctrl: true,
        ..Default::default()
    };
    assert_eq!(
        terminal_key('c' as u32, ctrl, false),
        Some(Key::Character('c'))
    );
    assert_eq!(terminal_key('x' as u32, Modifiers::default(), true), None);
    assert_eq!(terminal_key(96, ctrl, false), None);
    assert_eq!(control_character("c", false, true), Some(Key::Character('c')));
    assert_eq!(control_character("c", true, true), None);
    assert_eq!(
        terminal_key(input::Key::F12.code(), ctrl, false),
        Some(Key::Function(12))
    );
}

#[cfg(all(test, feature = "counting", target_os = "linux"))]
#[test]
fn terminal_wheel_frames_allocate_nothing_after_warmup() {
    use app_core::terminal::{TermDamage, Terminal};
    use pxui::FrameIn;

    mem_sys::set_peer(pxui::library_counter);
    let mut store = app_core::fixtures::store();
    store.sessions[0].transport = "shell".into();
    let mut shell = Shell::new(Route::Session {
        machine: store.sessions[0].node_id.clone(),
        id: store.sessions[0].id.clone(),
        filters: Default::default(),
    });
    let mut ui = Ui::new(&app_ui::Theme::ui_desc()).unwrap();
    let mut damage = TermDamage::default();
    let mut terminal = Terminal::new(GridSize::DEFAULT);
    terminal.ingest(b"fixture terminal\r\n");
    terminal.snapshot(&mut damage);
    shell.terminal.set_live_status(Some(TerminalStatus::Ready));
    shell.terminal.apply(&mut ui, &damage).unwrap();
    let pointer = Event::pointer(Event::POINTER_MOVED, 0, 100.0, 110.0);
    let wheel = Event::pointer(Event::SCROLLED, 0, 0.0, 1.0);
    let mut trackpad = Event::pointer(Event::TRACKPAD_SCROLLED, 1, 0.0, 16.0);
    let mut allocations = 0;
    for index in 0..182 {
        terminal.ingest(if index % 2 == 0 { b"\x1b[Hredraw A" } else { b"\x1b[Hredraw B" });
        terminal.snapshot(&mut damage);
        let time = index as f64 / 60.0;
        trackpad.value = time;
        let events = [pointer, if index % 2 == 0 { wheel } else { trackpad }];
        mem_sys::local_reset();
        shell.terminal.apply(&mut ui, &damage).unwrap();
        ui.frame(&FrameIn::new(390.0, 700.0).time(time).events(&events), &mut |ui| { shell.frame(ui, &store); }).unwrap();
        let scroll = shell.terminal.scroll(&mut ui);
        if index >= 82 {
            allocations += mem_sys::local_alloc_count();
            assert_eq!(scroll.map(|(lines, _)| lines), Some(if index % 2 == 0 { 3 } else { 1 }));
        }
    }
    assert_eq!(allocations, 0);
}
