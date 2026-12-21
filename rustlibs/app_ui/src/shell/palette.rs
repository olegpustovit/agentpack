use app_core::store::{SessionRow, Store};
use pxui::{ui::Pick, KeyCode, Mods, Overlay, PickRow, Picker, Ui};

use super::Shell;
use crate::{Route, SessionQuery};

pub(super) const COMMAND: Mods = if cfg!(any(target_os = "macos", target_os = "ios")) {
    Mods::META
} else {
    Mods::CTRL
};

const SHORTCUTS: &[(&str, &str, &str)] = &[
    ("Command palette", "⌘K", "Ctrl+K / Ctrl+Shift+K"),
    ("Toggle terminal", "⌘J", "Ctrl+J"),
    ("New shell", "Ctrl+Shift+`", "Ctrl+Shift+`"),
    ("Next session that needs you", "⌘⇧J", "Ctrl+Shift+J"),
    ("List shortcuts", "?", "?"),
];

#[derive(Clone, Copy)]
enum Target {
    Session(usize),
    New,
    Agents,
    Build,
    System(&'static str),
    Terminal(bool),
    Install,
}

struct Entry {
    target: Target,
    label: Box<str>,
    detail: Box<str>,
    group: &'static str,
    score: u8,
}

pub(super) struct Palette {
    pub open: bool,
    query: String,
    entries: Vec<Entry>,
    dirty: bool,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            open: false,
            query: String::with_capacity(256),
            entries: Vec::new(),
            dirty: true,
        }
    }
}

pub(super) fn needs_you(row: &SessionRow) -> bool {
    row.reachable
        && row.running
        && row.ended_at.is_none()
        && row.closed_at.is_none()
        && row.archived_at.is_none()
        && row.conversation_state.as_ref() == "needs_you"
}

fn current(route: &Route, row: &SessionRow) -> bool {
    matches!(route, Route::Session { machine, id, .. } if machine == &row.node_id && id == &row.id)
}

pub(super) fn next_needs_you<'a>(route: &Route, rows: &'a [SessionRow]) -> Option<&'a SessionRow> {
    let mut waiting = rows.iter().filter(|row| needs_you(row));
    let first = waiting.next()?;
    if current(route, first) || waiting.by_ref().any(|row| current(route, row)) {
        waiting.next().or(Some(first))
    } else {
        Some(first)
    }
}

fn score(label: &str, detail: &str, query: &str) -> u8 {
    if !query
        .split_whitespace()
        .all(|word| label.contains(word) || detail.contains(word))
    {
        return 0;
    }
    if label.starts_with(query) {
        4
    } else if label
        .split(|c: char| c.is_whitespace() || "/·._-".contains(c))
        .any(|word| word.starts_with(query))
    {
        3
    } else if label.contains(query) {
        2
    } else {
        1
    }
}

impl Palette {
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn open(&mut self, shortcuts: bool) {
        self.open = true;
        self.query.clear();
        if shortcuts {
            self.query.push('?');
        }
        self.invalidate();
    }

    pub fn prepare(&mut self, store: &Store, route: &Route, crew: bool) {
        if !self.open || !self.dirty {
            return;
        }
        self.dirty = false;
        self.entries.clear();
        let query = self.query.trim().to_lowercase();
        if query.starts_with('?') {
            return;
        }
        let mut push = |target, group, label: &str, detail: &str| {
            let rank = score(&label.to_lowercase(), &detail.to_lowercase(), &query);
            if rank != 0 {
                self.entries.push(Entry {
                    target,
                    label: label.into(),
                    detail: detail.into(),
                    group,
                    score: rank,
                });
            }
        };
        let mut sessions = |group, include: fn(&SessionRow) -> bool| {
            for (index, row) in store
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, row)| include(row))
            {
                let label = if row.name.is_empty() {
                    &row.id
                } else {
                    &row.name
                };
                let machine = store
                    .gateways
                    .iter()
                    .find(|node| node.id == row.node_id)
                    .map_or(row.node_id.as_ref(), |node| node.name.as_ref());
                let detail = format!(
                    "{} · {} · {} · {}",
                    row.harness, row.mode, row.directory, machine
                );
                push(Target::Session(index), group, label, &detail);
            }
        };
        sessions("Needs you", needs_you);
        if let Some(row) = store.sessions.iter().find(|row| current(route, row)) {
            if row.transport.as_ref() == "acp" && row.archived_at.is_none() {
                push(
                    Target::Terminal(false),
                    "This session",
                    "Toggle terminal",
                    "",
                );
                if row.reachable {
                    push(Target::Terminal(true), "This session", "New shell", "");
                }
            }
            if row.reachable {
                push(Target::Install, "This session", "Install package…", "");
            }
        }
        push(Target::New, "Go to", "New chat", "");
        if crew {
            push(Target::Agents, "Go to", "Agents", "");
        }
        push(Target::Build, "Go to", "Build", "");
        for (label, anchor) in [
            ("System", "usage"),
            ("Usage", "usage"),
            ("Machines", "machines"),
            ("Settings", "settings"),
        ] {
            push(Target::System(anchor), "Go to", label, "");
        }
        if !query.is_empty() {
            for (group, history) in [("Sessions", false), ("History", true)] {
                for (index, row) in store.sessions.iter().enumerate() {
                    if (history && row.closed_at.is_some() && row.parent_id.is_empty())
                        || (!history
                            && row.closed_at.is_none()
                            && row.archived_at.is_none()
                            && !needs_you(row))
                    {
                        let label = if row.name.is_empty() {
                            &row.id
                        } else {
                            &row.name
                        };
                        let machine = store
                            .gateways
                            .iter()
                            .find(|node| node.id == row.node_id)
                            .map_or(row.node_id.as_ref(), |node| node.name.as_ref());
                        let detail = format!(
                            "{} · {} · {} · {}",
                            row.harness, row.mode, row.directory, machine
                        );
                        push(Target::Session(index), group, label, &detail);
                    }
                }
            }
        }
        self.entries.sort_by_key(|row| {
            let group = match row.group {
                "Needs you" => 0,
                "This session" => 1,
                "Go to" => 2,
                "Sessions" => 3,
                _ => 4,
            };
            (group, 4 - row.score)
        });
    }

    fn draw(&mut self, ui: &mut Ui) -> Option<Target> {
        let mut selected = None;
        let overlay = ui.modal(
            "command-palette",
            &Overlay::DEFAULT.name("Command palette").w_px(560.0),
            |ui| {
                let result = ui.picker(
                    "commands",
                    "Find a chat or command",
                    &self.query,
                    &Picker::DEFAULT.slash(false),
                    &mut |_, rows| {
                        let mut group = "";
                        for entry in &self.entries {
                            let mut row = PickRow::new(&entry.label).detail(&entry.detail);
                            if entry.group != group {
                                group = entry.group;
                                row = row.heading(group);
                            }
                            rows.push(row);
                        }
                    },
                );
                if result.query != self.query && result.query.len() <= self.query.capacity() {
                    self.query.clear();
                    self.query.push_str(result.query);
                    self.dirty = true;
                } else if let Pick::Pick(index) = result.pick {
                    selected = self.entries.get(index as usize).map(|row| row.target);
                }
                if self.query.trim_start().starts_with('?') {
                    for &(label, mac, other) in SHORTCUTS {
                        ui.label_fmt(
                            format_args!(
                                "{label}    {}",
                                if COMMAND == Mods::META { mac } else { other }
                            ),
                            pxui::Label::BODY,
                        );
                    }
                } else if self.entries.is_empty() && !self.dirty {
                    ui.label("No matches", pxui::Label::BODY);
                }
            },
        );
        self.open = overlay.open && selected.is_none();
        selected
    }
}

impl Shell {
    pub fn prepare_palette(&mut self, store: &Store) {
        self.palette
            .prepare(store, &self.route, self.crew.available());
    }

    pub(super) fn palette_frame(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let key = ui.key_pressed(KeyCode::Char('k'), COMMAND)
            || (COMMAND == Mods::CTRL
                && ui.key_pressed(KeyCode::Char('k'), COMMAND.with(Mods::SHIFT)));
        let shortcuts = !ui.text_input_focused()
            && (ui.key_pressed(KeyCode::Char('?'), Mods::NONE)
                || ui.key_pressed(KeyCode::Char('?'), Mods::SHIFT));
        if key || shortcuts {
            if self.palette.open && key {
                self.palette.open = false;
            } else {
                self.palette.open(shortcuts);
            }
        }
        if !self.palette.open {
            return key;
        }
        if let Some(target) = self.palette.draw(ui) {
            let route = match target {
                Target::Session(index) => store.sessions.get(index).map(session_route),
                Target::New => Some(Route::Sessions {
                    filters: SessionQuery {
                        new: true,
                        ..SessionQuery::default()
                    },
                }),
                Target::Build => Some(Route::Sessions {
                    filters: SessionQuery::default(),
                }),
                Target::Agents => Some(Route::Agents),
                Target::System(anchor) => Some(Route::System {
                    query: Default::default(),
                    anchor: Some(anchor.into()),
                }),
                Target::Terminal(child) => {
                    self.terminal.command(child);
                    None
                }
                Target::Install => store
                    .sessions
                    .iter()
                    .find(|row| current(&self.route, row))
                    .map(|row| Route::Project {
                        machine: row.node_id.clone(),
                        folder: row.directory.clone(),
                        install: true,
                        find: None,
                    }),
            };
            if let Some(route) = route {
                self.navigate(route);
            }
            return true;
        }
        key || shortcuts || (self.palette.open && self.palette.dirty)
    }
}

pub(super) fn session_route(row: &SessionRow) -> Route {
    Route::Session {
        machine: row.node_id.clone(),
        id: row.id.clone(),
        filters: SessionQuery::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_matches_words_in_label_and_detail() {
        assert_eq!(score("build server", "codex", "build"), 4);
        assert_eq!(score("open build server", "codex", "build"), 3);
        assert_eq!(score("open rebuild", "codex", "build"), 2);
        assert_eq!(score("build server", "codex", "codex build"), 1);
        assert_eq!(score("build server", "codex", "claude build"), 0);
    }
}
