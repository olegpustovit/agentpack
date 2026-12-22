use super::{visibility, Alerts};
use app_core::client::Error;
use app_core::readers::session_actions::{MovePreview, SessionChange, SessionCommand};
use app_core::store::{SessionRow, Store};
use pxui::ui::{Menu, MenuContext, MenuItem};
use pxui::{Button, KeyCode, Mods, Overlay, Point, TextField, Ui};

use super::palette::session_route;
use crate::Route;
use std::fmt::Write;

struct Target {
    node: Box<str>,
    id: Box<str>,
}

impl Target {
    fn new(row: &SessionRow) -> Self {
        Self {
            node: row.node_id.clone(),
            id: row.id.clone(),
        }
    }

    fn row<'a>(&self, store: &'a Store) -> Option<&'a SessionRow> {
        store.session(&self.node, &self.id)
    }
}

#[derive(Default)]
pub(super) struct RowMenu {
    open: Option<(Target, Point)>,
    rename: Option<(Target, String)>,
    pub command: Option<SessionCommand>,
    pending: bool,
    retry: Option<SessionCommand>,
    confirmation: Option<SessionCommand>,
    alerts: Alerts,
    move_target: Option<Target>,
    move_preview: Option<MovePreview>,
    load_move: bool,
    destination: Option<Box<str>>,
    copied_link: String,
    copied_until: Option<f64>,
}

pub(super) enum Local {
    Route(Route),
    Terminal(Route),
    Visibility(visibility::Change),
}

impl RowMenu {
    pub fn open(&mut self, row: &SessionRow, point: Point) {
        self.copied_until = None;
        self.open = Some((Target::new(row), point));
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

    pub fn rename(&mut self, row: &SessionRow) {
        if !self.pending
            && row.archived_at.is_none()
            && row.conversation_state.as_ref() != "starting"
        {
            let mut text = String::with_capacity(320);
            text.push_str(&row.name);
            self.rename = Some((Target::new(row), text));
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store, changing_visibility: bool) -> (bool, Option<Local>) {
        let mut dirty = self.alerts.draw(ui);
        if let Some(confirmed) = self.alerts.take_confirmation() {
            let command = self.confirmation.take();
            if confirmed {
                self.command = command;
            }
            dirty = true;
        }
        if self.pending {
            ui.label("Updating session", pxui::Label::CAPTION);
        } else if self.retry.is_some()
            && ui
                .button(
                    "retry-session-action",
                    "Retry session action",
                    &Button::DEFAULT,
                )
                .clicked
        {
            self.command = self.retry.take();
            dirty = true;
        }
        if let Some(until) = self.copied_until {
            if ui.now() >= until {
                self.open = None;
                self.copied_until = None;
            } else {
                ui.repaint_after(until - ui.now());
            }
        }
        if let Some((target, point)) = &self.open {
            let Some(row) = target.row(store) else {
                self.open = None;
                return (true, None);
            };
            let live = row.reachable && row.archived_at.is_none();
            let is_chat = row.transport.as_ref() == "acp";
            let busy = self.pending;
            let closed = row.closed_at.is_some();
            let chosen = ui.menu(
                "session-context",
                *point,
                &[
                    MenuItem::new("Rename…").shortcut("F2").disabled(
                        busy || row.archived_at.is_some()
                            || row.conversation_state.as_ref() == "starting",
                    ),
                    MenuItem::new("Copy session ID"),
                    MenuItem::new(if self.copied_until.is_some() { "Copied" } else { "Copy link" }),
                    MenuItem::new("Copy path").disabled(row.directory.is_empty()),
                    MenuItem::new(""),
                    MenuItem::new("Open in terminal").disabled(!live),
                    MenuItem::new("Install package…").disabled(!row.reachable),
                    MenuItem::new("Project settings…").disabled(!row.reachable),
                    MenuItem::new(if is_chat && !row.running {
                        "Resume"
                    } else {
                        "Restart…"
                    })
                    .disabled(
                        busy || !if is_chat && !row.running {
                            SessionChange::Resume.allowed(row)
                        } else {
                            SessionChange::Restart.allowed(row)
                        },
                    ),
                    MenuItem::new("Stop agent…")
                        .disabled(busy || !SessionChange::Stop.allowed(row)),
                    MenuItem::new(if closed { "Reopen" } else { "Close" })
                        .disabled(busy || changing_visibility || !row.reachable || row.archived_at.is_some()),
                    MenuItem::new("Fork chat").disabled(busy || !SessionChange::Fork.allowed(row)),
                    MenuItem::new(if row.tools {
                        "Turn off agentpack tools"
                    } else {
                        "Turn on agentpack tools"
                    })
                    .disabled(busy || !SessionChange::Tools(!row.tools).allowed(row)),
                    MenuItem::new("Move to…").disabled(
                        busy || !SessionChange::can_move(row)
                            || !store
                                .gateways
                                .iter()
                                .any(|peer| peer.online && peer.id != row.node_id),
                    ),
                ],
                &Menu::DEFAULT
                    .name("Session actions")
                    .context(MenuContext::DEFAULT),
            );
            if chosen.dismissed || chosen.chosen.is_some() {
                if chosen.chosen != Some(2) {
                    self.open = None;
                    self.copied_until = None;
                }
                let local = match chosen.chosen {
                    Some(0) => {
                        self.rename(row);
                        None
                    }
                    Some(1) => {
                        let _ = ui.request_clipboard_write(&row.id);
                        None
                    }
                    Some(2) => {
                        self.copied_link.clear();
                        let _ = write!(
                            self.copied_link,
                            "agentpack://sessions/{}/{}",
                            row.node_id, row.id
                        );
                        if ui.request_clipboard_write(&self.copied_link).is_ok() {
                            self.copied_until = Some(ui.now() + 2.0);
                        }
                        None
                    }
                    Some(3) => {
                        let _ = ui.request_clipboard_write(&row.directory);
                        None
                    }
                    Some(5) => Some(Local::Terminal(session_route(row))),
                    Some(6 | 7) => Some(Local::Route(Route::Project {
                        machine: row.node_id.clone(),
                        folder: row.directory.clone(),
                        install: chosen.chosen == Some(6),
                        find: None,
                    })),
                    Some(8) => {
                        self.submit(
                            row,
                            if is_chat && !row.running {
                                SessionChange::Resume
                            } else {
                                SessionChange::Restart
                            },
                        );
                        None
                    }
                    Some(9) => {
                        self.submit(row, SessionChange::Stop);
                        None
                    }
                    Some(10) => Some(Local::Visibility(visibility::Change::from_row(
                        row, !closed,
                    ))),
                    Some(11) => {
                        self.submit(row, SessionChange::Fork);
                        None
                    }
                    Some(12) => {
                        self.submit(row, SessionChange::Tools(!row.tools));
                        None
                    }
                    Some(13) => {
                        self.move_sheet(row);
                        None
                    }
                    _ => None,
                };
                return (true, local);
            }
        }
        if let Some(target) = &self.move_target {
            let Some(row) = target.row(store).filter(|row| SessionChange::can_move(row)) else {
                self.move_target = None;
                return (true, None);
            };
            let mut action = None;
            let mut cancelled = false;
            let modal = ui.modal(
                "move-session",
                &Overlay::DEFAULT.name("Move chat to another machine"),
                |ui| {
                    ui.label(&row.name, pxui::Label::TITLE);
                    ui.label(
                        "Moves the chat and its checkout. Running agents in this chat stop first.",
                        pxui::Label::BODY,
                    );
                    for (i, peer) in store
                        .gateways
                        .iter()
                        .enumerate()
                        .filter(|(_, peer)| peer.id != row.node_id)
                    {
                        let checkout = self.move_preview.as_ref().and_then(|preview| preview.destinations.iter().find(|row| row.node == peer.id));
                        let unavailable = peer.needs_update || checkout.is_some_and(|checkout| checkout.needs_update);
                        let summary = if !peer.online { "Offline" } else if unavailable { "Needs update" }
                            else { checkout.map_or("Checking checkout…", |row| row.summary.as_ref()) };
                        ui.id(i as u64, |ui| { ui.row(pxui::ui::Node::row().gap(8.0), |ui| {
                            let chosen = self.destination.as_ref() == Some(&peer.id);
                            if ui.button("move-peer", &peer.name, &Button::DEFAULT.selected(chosen).disabled(!peer.online || unavailable)).clicked {
                                self.destination = Some(peer.id.clone());
                            }
                            ui.label(summary, pxui::Label::CAPTION);
                        }); });
                    }
                    let selected = store
                        .gateways
                        .iter()
                        .find(|peer| peer.online && !peer.needs_update && self.destination.as_ref() == Some(&peer.id)
                            && !self.move_preview.as_ref().is_some_and(|preview| preview.destinations.iter().any(|row| row.node == peer.id && row.needs_update)));
                    if let Some(preview) = self.move_preview.as_ref().filter(|preview| !preview.branch.is_empty()) {
                        ui.label(&preview.branch, pxui::Label::CAPTION);
                    }
                    if ui
                        .button(
                            "confirm-move",
                            "Move",
                            &Button::DEFAULT.disabled(selected.is_none()),
                        )
                        .clicked
                    {
                        action = selected.map(|peer| SessionChange::Move(peer.id.clone()));
                    }
                    cancelled = ui.button("cancel-move", "Cancel", &Button::DEFAULT).clicked;
                },
            );
            if let Some(change) = action {
                self.submit(row, change);
                self.move_target = None;
                return (true, None);
            }
            if cancelled || !modal.open {
                self.move_target = None;
                return (true, None);
            }
        }
        if let Some((target, text)) = &mut self.rename {
            let Some(row) = target.row(store) else {
                self.rename = None;
                return (true, None);
            };
            let mut save = false;
            let mut cancel = false;
            let response = ui.modal(
                "rename-session",
                &Overlay::DEFAULT.name("Rename session"),
                |ui| {
                    let field = ui.text_field(
                        "session-name",
                        text,
                        &TextField::DEFAULT.name("Session name"),
                    );
                    let field_response = field.response;
                    if let Some(value) = field.changed {
                        if value.len() <= text.capacity() {
                            text.clear();
                            text.push_str(value);
                        }
                    }
                    let enter =
                        field_response.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
                    ui.focus_default(&field_response.handle);
                    let valid = !text.trim().is_empty()
                        && text.trim().chars().count() <= 80
                        && !text.trim().chars().any(char::is_control);
                    save = (ui
                        .button("rename-save", "Save", &Button::DEFAULT.disabled(!valid))
                        .clicked
                        || enter)
                        && valid;
                    cancel = ui
                        .button("rename-cancel", "Cancel", &Button::DEFAULT)
                        .clicked;
                },
            );
            if save {
                let name = text.trim();
                if name != row.name.as_ref() {
                    self.command =
                        Some(SessionCommand::new(row, SessionChange::Rename(name.into())));
                }
            }
            if save || cancel || !response.open {
                self.rename = None;
                return (true, None);
            }
        }
        (dirty, None)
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

    pub(super) fn submit(&mut self, row: &SessionRow, change: SessionChange) -> bool {
        if self.pending || !change.allowed(row) {
            return false;
        }
        let prompt = match change {
            SessionChange::Stop => Some((
                "Stop agent?",
                "The agent stops. Its session history stays available.",
            )),
            SessionChange::Restart if row.running => Some((
                "Restart agent?",
                "The running agent stops and restarts in this session.",
            )),
            _ => None,
        };
        let command = SessionCommand::new(row, change);
        if let Some((title, body)) = prompt {
            self.confirmation = Some(command);
            self.alerts.confirm_irreversible(title, body);
        } else {
            self.command = Some(command);
        }
        true
    }
}
