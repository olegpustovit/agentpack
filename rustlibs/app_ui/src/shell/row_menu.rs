//! A chat's actions: its menu, the alert before work would be lost, and the sheet that moves it.
use app_core::client::Error;
use app_core::readers::session_actions::{MovePreview, SessionChange, SessionCommand};
use app_core::store::{Gateway, SessionRow, Store};
use pxui::ui::{Align, Look, MenuItem, Node, Role, Size};
use pxui::{Fill, Pressable, Ui};

use super::build_list::{MenuAt, busy, harness_name, machine_name, project_directory, session_label};
use super::palette::{COMMAND, session_route};
use super::visibility;
use crate::Route;
use crate::theme::{CONTROL, CONTROL_EDGE, CONTROL_OFF};
use crate::kit::{self, BODY, CTL, META, S, TEXT, TEXT2, ink};

struct Target {
    node: Box<str>,
    id: Box<str>,
}

impl Target {
    fn new(row: &SessionRow) -> Self { Self { node: row.node_id.clone(), id: row.id.clone() } }

    fn row<'a>(&self, store: &'a Store) -> Option<&'a SessionRow> { store.session(&self.node, &self.id) }
}

/// What the alert asks about.
enum Ask {
    Command(SessionCommand),
    Close(Vec<visibility::Change>),
}

#[derive(Default)]
pub(super) struct RowMenu {
    open: Option<(Target, MenuAt)>,
    pub command: Option<SessionCommand>,
    pending: bool,
    retry: Option<SessionCommand>,
    ask: Option<Ask>,
    move_target: Option<Target>,
    move_preview: Option<MovePreview>,
    load_move: bool,
    destination: Option<Box<str>>,
}

pub(super) enum Local {
    Rename(Box<str>, Box<str>),
    Route(Route),
    Reconnect(Route),
    /// Close or reopen this chat.
    Close(Box<str>, Box<str>),
    Visibility(Vec<visibility::Change>),
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Rename,
    CopyId,
    Restart,
    Move,
    Install,
    Settings,
    Tools,
    Reconnect,
    CloseTerminal,
    Stop,
    Close,
}

impl RowMenu {
    pub fn open(&mut self, row: &SessionRow, at: MenuAt) { self.open = Some((Target::new(row), at)); }

    /// The chat whose menu was opened on its row.
    pub fn row_opened(&self) -> Option<(&str, &str)> {
        self.open.as_ref().filter(|(_, at)| matches!(at, MenuAt::Point(_))).map(|(target, _)| (target.node.as_ref(), target.id.as_ref()))
    }

    pub fn move_sheet(&mut self, row: &SessionRow) {
        self.move_target = Some(Target::new(row));
        self.move_preview = None;
        self.load_move = true;
        self.destination = None;
    }

    pub fn take_move_request(&mut self, store: &Store) -> Option<SessionRow> {
        if !std::mem::take(&mut self.load_move) { return None; }
        self.move_target.as_ref()?.row(store).cloned()
    }

    pub fn receive_move(&mut self, preview: MovePreview) {
        if self.move_target.as_ref().is_some_and(|target| target.id == preview.session && target.node == preview.node) {
            self.move_preview = Some(preview);
        }
    }

    pub fn retry(&mut self) { self.command = self.retry.take(); }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store, route: &Route, changing_visibility: bool) -> (bool, Option<Local>) {
        if self.ask.is_some() {
            let answer = self.draw_ask(ui, store);
            if answer != kit::Answer::Open {
                let ask = self.ask.take().filter(|_| answer == kit::Answer::Confirmed);
                return (true, match ask {
                    Some(Ask::Command(command)) => { self.command = Some(command); None }
                    Some(Ask::Close(changes)) => Some(Local::Visibility(changes)),
                    None => None,
                });
            }
        }
        if self.move_target.is_some() && self.draw_move(ui, store) { return (true, None); }
        let Some((target, at)) = &self.open else { return (false, None) };
        let Some(row) = target.row(store) else {
            self.open = None;
            return (true, None);
        };
        let at = *at;
        let chosen = self.draw_menu(ui, store, row, route, changing_visibility, at);
        let Some(act) = chosen else { return (false, None) };
        self.open = None;
        let local = act.and_then(|act| match act {
            Act::Rename => Some(Local::Rename(row.node_id.clone(), row.id.clone())),
            Act::CopyId => { let _ = ui.request_clipboard_write(&row.id); None }
            Act::Restart => { self.submit(row, if resumes(row) { SessionChange::Resume(None) } else { SessionChange::Restart }); None }
            Act::Move => { self.move_sheet(row); None }
            Act::Install | Act::Settings => Some(Local::Route(Route::Project {
                machine: row.node_id.clone(), folder: project_directory(row).into(), install: act == Act::Install, find: None,
            })),
            Act::Tools => { self.submit(row, SessionChange::Tools(!row.tools)); None }
            Act::Reconnect => Some(Local::Reconnect(session_route(row))),
            Act::CloseTerminal => Some(Local::Route(Route::Sessions { filters: Default::default() })),
            Act::Stop => { self.submit(row, SessionChange::Stop); None }
            Act::Close => Some(Local::Close(row.node_id.clone(), row.id.clone())),
        });
        (true, local)
    }

    /// `None` while open, `Some(None)` once dismissed.
    fn draw_menu(&self, ui: &mut Ui, store: &Store, row: &SessionRow, route: &Route, changing_visibility: bool, at: MenuAt) -> Option<Option<Act>> {
        let chat = row.transport.as_ref() == "acp";
        let reachable = row.reachable && row.archived_at.is_none();
        let free = !self.pending;
        let selected = matches!(route, Route::Session { machine, id, .. } if *machine == row.node_id && *id == row.id);
        let closed = row.closed_at.is_some();
        let change = |change: SessionChange| free && change.allowed(row);
        // Only what applies is listed, in groups.
        let items = [
            (0, Act::Rename, "Rename…", "F2", free && row.archived_at.is_none() && row.conversation_state.as_ref() != "starting"),
            (0, Act::CopyId, "Copy session ID", "", true),
            (1, Act::Restart, if resumes(row) { "Resume" } else { "Restart…" }, "", change(if resumes(row) { SessionChange::Resume(None) } else { SessionChange::Restart })),
            (1, Act::Move, "Move to…", "", free && SessionChange::can_move(row) && store.gateways.iter().any(|peer| peer.online)),
            (1, Act::Install, "Install package…", "", row.reachable && !row.directory.is_empty()),
            (1, Act::Settings, "Project settings…", "", row.reachable && !row.directory.is_empty()),
            (1, Act::Tools, if row.tools { "agentpack tools: on" } else { "agentpack tools: off" }, "", change(SessionChange::Tools(!row.tools))),
            (1, Act::Reconnect, "Reconnect", "", !chat && reachable && row.interactive != Some(false)),
            (1, Act::CloseTerminal, "Close terminal", "", !chat && selected),
            (2, Act::Stop, "Stop agent…", "", change(SessionChange::Stop)),
            (2, Act::Close, if closed { "Reopen" } else { "Close" }, if closed { "" } else if COMMAND == pxui::Mods::META { "⌘⌫" } else { "Ctrl+Del" },
                free && !changing_visibility && row.reachable && row.archived_at.is_none()),
        ];
        let mut acts = [None; 24];
        let mut rows = [MenuItem::new(""); 24];
        let mut count = 0;
        let mut last = 0;
        for (group, act, text, shortcut, shown) in items {
            if !shown { continue; }
            // An empty item is a line between two groups.
            if group != last && count > 0 { count += 1; }
            last = group;
            let item = MenuItem::new(text).shortcut(shortcut);
            (rows[count], acts[count]) = (if act == Act::Stop { item.danger() } else { item }, Some(act));
            count += 1;
        }
        let chosen = match at {
            MenuAt::Point(at) => kit::menu(ui, "session-context", at, "Session actions", &rows[..count]),
            MenuAt::Under(anchor) => kit::menu_under(ui, "session-context", anchor, true, "Session actions", &rows[..count]),
        };
        match chosen.chosen {
            Some(at) => Some(acts[at]),
            None => chosen.dismissed.then_some(None),
        }
    }

    fn draw_ask(&self, ui: &mut Ui, store: &Store) -> kit::Answer {
        let sessions = |count: usize| format!("{count} sessions");
        let (verb, action, body, rows, count) = match self.ask.as_ref().expect("an open question") {
            Ask::Close(changes) => {
                let busy: Vec<_> = changes.iter().filter_map(|change| store.session(&change.node, &change.session)).filter(|row| stops(store, row)).collect();
                let body = format!("{} still busy and will stop. {} in History.",
                    if busy.len() == 1 { "This agent is".into() } else { format!("{} agents are", busy.len()) },
                    if changes.len() == 1 { "The session stays".into() } else { format!("All {} stay", sessions(changes.len())) });
                ("Close", "Stop and Close", body, busy, changes.len())
            }
            Ask::Command(command) => {
                let rows = store.session(&command.node, &command.id).into_iter().collect();
                if command.change == SessionChange::Stop { ("Stop", "Stop Agent", "Stopped sessions stay in the list so you can resume them.".into(), rows, 1) }
                else { ("Restart", "Restart Agent", "The current turn may end unless the agent can resume.".into(), rows, 1) }
            }
        };
        let Some(first) = rows.first() else { return kit::Answer::Cancelled };
        let title = if count == 1 { format!("{verb} “{}”?", session_label(first)) } else { format!("{verb} {}?", sessions(count)) };
        const SHOWN: usize = 8;
        kit::confirm_with(ui, "session-ask", &title, &body, action, true, |ui| {
            for row in rows.iter().take(SHOWN) {
                let line = format!("{} {} on {} · {}", if verb == "Restart" { "Restarts" } else { "Stops" }, harness_name(&row.harness), machine_name(store, row), session_label(row));
                ui.row(Node::row().w(Size::Grow).padding(pxui::geom::Edges::xy(0.0, S[1])), |ui| { ui.label(&line, BODY.color(TEXT2).grow().wrap()); });
            }
            if rows.len() > SHOWN { ui.label(&format!("And {} more", rows.len() - SHOWN), BODY.color(TEXT2)); }
        })
    }

    /// Returns whether the sheet closed.
    fn draw_move(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let Some(row) = self.move_target.as_ref().and_then(|target| target.row(store)).filter(|row| SessionChange::can_move(row)) else {
            self.move_target = None;
            return true;
        };
        let mut answer = kit::Answer::Open;
        let open = kit::sheet(ui, "move-session", "Move to another machine", 360.0, |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                ui.label("Move to another machine", kit::TITLE.role(Role::Heading));
                ui.label(&session_label(row), META.grow().ellipsis());
            });
            ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                let local = self.move_preview.iter().flat_map(|preview| &preview.destinations)
                    .find_map(|checkout| Some(Gateway { id: checkout.node.clone(), name: checkout.local_name.clone()?, online: true, ..Gateway::default() }));
                for (at, peer) in local.iter().chain(&store.gateways).enumerate().filter(|(_, peer)| peer.id != row.node_id) {
                    let checkout = self.move_preview.as_ref().and_then(|preview| preview.destinations.iter().find(|row| row.node == peer.id));
                    let outdated = peer.needs_update || checkout.is_some_and(|checkout| checkout.needs_update);
                    let summary = if !peer.online { "Offline" } else if outdated { "Needs update" } else { checkout.map_or("", |row| row.summary.as_ref()) };
                    let chosen = self.destination.as_ref() == Some(&peer.id);
                    let node = Node::row().w(Size::Grow).min_h(if kit::phone() { *CTL } else { 24.0 }).gap(S[2]).align(Align::Center);
                    let press = kit::press(ui, at as i64, &peer.name, node, &Pressable::DEFAULT.selected(chosen).disabled(!peer.online || outdated), |ui, _| {
                        radio(ui, chosen, !peer.online || outdated);
                        ui.label(&peer.name, if peer.online { BODY.grow().ellipsis() } else { BODY.color(TEXT2).grow().ellipsis() });
                        ui.label(summary, *META);
                    });
                    ui.set_role(&press.handle, Role::Radio, pxui::A11yStates::CHECKABLE);
                    if press.clicked { self.destination = Some(peer.id.clone()); }
                }
            });
            if let Some(preview) = self.move_preview.as_ref().filter(|preview| !preview.branch.is_empty()) {
                ui.label(&preview.branch, META.grow().ellipsis());
            }
            let label = if row.running && row.conversation_state.as_ref() != "idle" { "Stop and move" } else { "Move" };
            answer = kit::sheet_actions(ui, label, self.destination.is_none());
        });
        let to = self.destination.clone().filter(|_| answer == kit::Answer::Confirmed);
        let closed = answer != kit::Answer::Open || !open;
        if closed { self.move_target = None; }
        if let Some(to) = to { self.submit(row, SessionChange::Move(to)); }
        closed
    }

    pub fn begin(&mut self) {
        self.pending = true;
        self.retry = None;
    }

    pub fn finish(&mut self, mut command: SessionCommand, result: Result<(), &Error>) {
        self.pending = false;
        if let Err(error) = result {
            if error.kind != app_core::client::ErrorKind::ReviewRequired {
                command.retry(error);
                self.retry = Some(command);
            }
        }
    }

    /// Closing stops a busy agent first, so that is asked; an idle chat closes at once and can be undone.
    /// The changes that close these chats, or reopen a closed one; asks first when an agent would stop.
    pub(super) fn close(&mut self, store: &Store, rows: &[&SessionRow]) -> Vec<visibility::Change> {
        let changes: Vec<_> = rows.iter().map(|row| visibility::Change::from_row(row, row.closed_at.is_none())).collect();
        if rows.iter().any(|row| row.closed_at.is_none() && stops(store, row)) {
            self.ask = Some(Ask::Close(changes));
            return Vec::new();
        }
        changes
    }

    pub(super) fn submit(&mut self, row: &SessionRow, change: SessionChange) -> bool {
        if self.pending || !change.allowed(row) { return false; }
        let ask = change == SessionChange::Stop || (change == SessionChange::Restart && row.running);
        let command = SessionCommand::new(row, change);
        if ask { self.ask = Some(Ask::Command(command)); } else { self.command = Some(command); }
        true
    }
}

/// Whether closing this chat stops work.
fn stops(store: &Store, row: &SessionRow) -> bool { busy(store, row) || !row.waiting.is_empty() }

/// Whether a chat's agent is off, so that it resumes instead of restarting.
fn resumes(row: &SessionRow) -> bool { row.transport.as_ref() == "acp" && !row.running }

/// The browser's 16 px radio button in ink.
fn radio(ui: &mut Ui, on: bool, disabled: bool) {
    let node = ui.node("radio", Node::DEFAULT.w_px(16.0).h_px(16.0).look(Look::NONE));
    ui.canvas(&node, move |paint, rect| {
        let at = (rect.x + 8.0, rect.y + 8.0);
        paint.circle(at, 7.5, Some(Fill::new(ink(CONTROL))), Some(pxui::Stroke::new(ink(if on { TEXT } else if disabled { CONTROL_OFF } else { CONTROL_EDGE }))));
        if on { paint.circle(at, 5.0, Some(Fill::new(ink(TEXT))), None); }
    });
}
