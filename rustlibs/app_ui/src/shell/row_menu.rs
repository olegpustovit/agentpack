use app_core::readers::sessions::{SessionChange, SessionCommand};
use app_core::store::{SessionRow, Store};
use pxui::ui::{Menu, MenuContext, MenuItem};
use pxui::{Button, KeyCode, Mods, Overlay, Point, TextField, Ui};

use super::palette::session_route;
use crate::Route;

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
        store
            .sessions
            .iter()
            .find(|row| row.id == self.id && row.node_id == self.node)
    }
}

#[derive(Default)]
pub(super) struct RowMenu {
    open: Option<(Target, Point)>,
    rename: Option<(Target, String)>,
    pub command: Option<SessionCommand>,
}

pub(super) enum Local {
    Route(Route),
    Terminal(Route),
}

impl RowMenu {
    pub fn open(&mut self, row: &SessionRow, point: Point) {
        self.open = Some((Target::new(row), point));
    }

    pub fn rename(&mut self, row: &SessionRow) {
        if row.archived_at.is_none() {
            let mut text = String::with_capacity(320);
            text.push_str(&row.name);
            self.rename = Some((Target::new(row), text));
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, store: &Store) -> (bool, Option<Local>) {
        if let Some((target, point)) = &self.open {
            let Some(row) = target.row(store) else {
                self.open = None;
                return (true, None);
            };
            let live = row.reachable && row.archived_at.is_none();
            let is_chat = row.transport.as_ref() == "acp";
            let closed = row.closed_at.is_some();
            let chosen = ui.menu(
                "session-context",
                *point,
                &[
                    MenuItem::new("Rename…")
                        .shortcut("F2")
                        .disabled(row.archived_at.is_some()),
                    MenuItem::new("Copy session ID").disabled(true),
                    MenuItem::new("Copy link").disabled(true),
                    MenuItem::new("Copy path").disabled(true),
                    MenuItem::new(""),
                    MenuItem::new("Open in terminal").disabled(!live),
                    MenuItem::new("Install package…").disabled(!row.reachable),
                    MenuItem::new("Project settings…").disabled(!row.reachable),
                    MenuItem::new("Restart…").disabled(!live || (is_chat && !row.running)),
                    MenuItem::new("Stop agent…")
                        .disabled(!live || !row.running || row.ended_at.is_some()),
                    MenuItem::new(if closed { "Reopen" } else { "Close" })
                        .disabled(row.archived_at.is_some()),
                ],
                &Menu::DEFAULT
                    .name("Session actions")
                    .context(MenuContext::DEFAULT),
            );
            if chosen.dismissed || chosen.chosen.is_some() {
                self.open = None;
                let local = match chosen.chosen {
                    Some(0) => {
                        self.rename(row);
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
                        self.submit(row, SessionChange::Restart);
                        None
                    }
                    Some(9) => {
                        self.submit(row, SessionChange::Stop);
                        None
                    }
                    Some(10) => {
                        self.submit(row, SessionChange::Close(!closed));
                        None
                    }
                    _ => None,
                };
                return (true, local);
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
                    let valid = text.trim().chars().count() <= 80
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
                let name = text.trim().into();
                self.submit(row, SessionChange::Rename(name));
            }
            if save || cancel || !response.open {
                self.rename = None;
                return (true, None);
            }
        }
        (false, None)
    }

    fn submit(&mut self, row: &SessionRow, change: SessionChange) {
        self.command = Some(SessionCommand {
            node: row.node_id.clone(),
            id: row.id.clone(),
            change,
        });
    }
}
