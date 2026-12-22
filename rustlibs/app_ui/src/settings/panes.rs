//! What the Vault, Oh My Pi and Memory read and change, and Memory's own page.
use super::*;
use super::omp::View;
use app_core::readers::system_panes::{GitHubIdentityDraft, GitImportCandidate, OmpCatalog, SecretKind};
use pxui::ui::Size;
use pxui::{Button, Label, TextField};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Vault,
    Git,
    Connections,
    Omp,
    Memory,
}

impl Pane {
    pub fn from_anchor(anchor: &str) -> Option<Self> {
        [Self::Vault, Self::Git, Self::Connections, Self::Omp, Self::Memory].into_iter().find(|pane| pane.anchor() == anchor)
    }

    pub fn anchor(self) -> &'static str {
        match self {
            Self::Vault => "vault",
            Self::Git => "git-identities",
            Self::Connections => "connections",
            Self::Omp => "omp",
            Self::Memory => "memory",
        }
    }
}

#[derive(Default)]
pub struct Panes {
    pub git: Option<Result<Vec<GitIdentity>, Error>>,
    pub connections: Option<Result<Vec<Connection>, Error>>,
    /// Servers projects installed that have no login.
    pub installed: Vec<Installed>,
    /// Where OAuth apps send people back.
    pub callback: Box<str>,
    pub omp: Option<Vec<OmpSetting>>,
    pub omp_models: Option<Result<OmpCatalog, Error>>,
    pub(super) omp_pending: Option<(Box<str>, OmpChange)>,
    omp_saved: bool,
    pub(super) omp_failure: Option<(Box<str>, OmpChange, Error)>,
    pub(super) omp_read_failure: Option<Error>,
    pub(super) view: View,
    pub memory: Option<Vec<Fact>>,
    memory_pending: Option<(Box<str>, MemoryChange)>,
    memory_saved: bool,
    memory_source: Option<Box<str>>,
    memory_failure: Option<(Box<str>, MemoryChange, Error)>,
    memory_read_failure: Option<Error>,
    history: bool,
    editing: Option<(Box<str>, String)>,
    pub(super) action: Option<PaneAction>,
    attempt: Option<(Connect, ConnectState)>,
    returned_login: Option<(Box<str>, ConnectState)>,
}

/// A sign-in to an MCP server.
#[derive(Clone, Default)]
pub struct Connect {
    pub address: Box<str>,
    pub label: Box<str>,
    pub client_id: Box<str>,
    pub client_secret: Box<str>,
    /// The packages that install the server; the login approves them.
    pub modules: Vec<Box<str>>,
}

pub enum PaneAction {
    Memory(Box<str>, MemoryChange),
    ReadMemory,
    Omp(Box<str>, OmpChange),
    ReadOmp,
    ReadOmpModels,
    OmpSignIn(Box<str>),
    CreateGit(GitHubIdentityDraft),
    CreateGitKey { id: Box<str>, upload: bool },
    UploadGitKey(Box<str>),
    DefaultGit(Box<str>),
    DeleteGit { id: Box<str>, remove_key: bool },
    DisconnectGitHub(Box<str>),
    GitEmail(Box<str>, Box<str>),
    GitAliases(Box<str>, Vec<Box<str>>),
    GitHubStart { target: GitHubLoginPurpose, scopes: String },
    GitHubAttach { identity: Box<str>, login: Box<str> },
    ScanGit,
    ImportGit { rows: Vec<GitImportCandidate>, default: Option<Box<str>> },
    Connect(Connect),
    StopConnectionWait,
    RemoveConnection(Box<str>),
    RevokeLogins,
    SaveSecret {
        kind: SecretKind,
        address: String,
        label: String,
        values: Vec<(String, String)>,
        id: Option<Box<str>>,
        share: bool,
        /// Agents had it already.
        given: bool,
    },
    Approval { credential: Box<str>, module: Box<str>, grant: bool },
}

#[derive(Clone)]
pub enum MemoryChange {
    Approve,
    Dismiss,
    Edit(String),
    Pin(bool),
    Forget,
    CheckForgotten,
    Restore,
}

pub struct Fact {
    pub id: Box<str>,
    pub text: Box<str>,
    pub scope: Box<str>,
    pub source: Box<str>,
    pub origin: Option<(Box<str>, u64)>,
    pub source_quote: Box<str>,
    pub pinned: bool,
    pub state: MemoryState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MemoryState {
    Proposed,
    Active,
    Forgotten,
    Replaced,
}

impl Panes {
    pub(crate) fn take_memory_source(&mut self) -> Option<Box<str>> { self.memory_source.take() }

    pub fn load_memory(&mut self, result: Result<Vec<Fact>, Error>) {
        match result {
            Ok(rows) => {
                (self.memory, self.memory_read_failure) = (Some(rows), None);
                if std::mem::take(&mut self.memory_saved) { self.memory_pending = None; }
            }
            Err(error) => {
                if error.kind == ErrorKind::NeedsUpdate { self.memory = None; }
                self.memory_read_failure = Some(error);
            }
        }
    }

    pub fn begin_memory(&mut self, key: Box<str>, change: MemoryChange) {
        self.memory_pending = Some((key, change));
        self.memory_saved = false;
        self.memory_failure = None;
    }

    pub fn finish_memory(&mut self, key: &str, result: Result<(), Error>) {
        if self.memory_pending.as_ref().is_none_or(|(id, _)| id.as_ref() != key) {
            return;
        }
        if let Err(error) = result {
            let (id, change) = self.memory_pending.take().unwrap();
            if error.kind != ErrorKind::ReviewRequired {
                self.memory_failure = Some((id, change, error));
            }
        } else {
            self.memory_saved = true;
        }
    }

    pub fn load_omp(&mut self, result: Result<Vec<OmpSetting>, Error>) {
        match result {
            Ok(rows) => {
                (self.omp, self.omp_read_failure) = (Some(rows), None);
                if std::mem::take(&mut self.omp_saved) { self.omp_pending = None; }
            }
            Err(error) => {
                if error.kind == ErrorKind::NeedsUpdate { self.omp = None; }
                self.omp_read_failure = Some(error);
            }
        }
    }

    pub fn begin_omp(&mut self, key: Box<str>, change: OmpChange) {
        self.omp_pending = Some((key, change));
        self.omp_saved = false;
        self.omp_failure = None;
    }

    pub fn finish_omp(&mut self, key: &str, result: Result<(), Error>) {
        if self.omp_pending.as_ref().is_none_or(|(id, _)| id.as_ref() != key) { return; }
        match result {
            Ok(()) => self.omp_saved = true,
            Err(error) => if let Some((key, change)) = self.omp_pending.take() { self.omp_failure = Some((key, change, error)); },
        }
    }

    pub(super) fn act(&mut self, action: PaneAction) { self.action = Some(action); }

    pub(super) fn read_omp(&mut self) {
        if self.omp.is_none() { self.act(PaneAction::ReadOmp); }
    }

    pub(super) fn identity(&self, id: &str) -> Option<&GitIdentity> { self.git.as_ref()?.as_ref().ok()?.iter().find(|row| row.id.as_ref() == id) }

    pub(super) fn connection(&self, id: &str) -> Option<&Connection> { self.connections.as_ref()?.as_ref().ok()?.iter().find(|row| row.id.as_ref() == id) }

    pub fn begin_connection(&mut self, connect: Connect) { self.attempt = Some((connect, ConnectState::Opening)); }

    pub fn stop_connection_wait(&mut self) { self.attempt = None; }

    pub(super) fn connecting(&self) -> bool { self.attempt.is_some() }

    pub(super) fn connection_state(&mut self, state: ConnectState) {
        if matches!(state, ConnectState::Connected) { self.attempt = None; }
        if let Some((_, current)) = &mut self.attempt { *current = state; }
    }

    // The sign-in that goes on in the person's browser.
    pub(super) fn draw_attempt(&self, ui: &mut Ui) -> Option<PaneAction> {
        let (connect, state) = self.attempt.as_ref()?;
        let (text, act) = match state {
            ConnectState::Failed(error) => {
                ledger::refusal(ui, "Couldn't complete the connection.", error);
                ("", "Try again")
            }
            ConnectState::Waiting => ("Finish signing in in your browser", "Stop waiting"),
            _ => ("Opening sign-in", ""),
        };
        let mut pressed = None;
        ui.row(Node::row().gap(S[3]).center(), |ui| {
            if !text.is_empty() { ui.label(text, *BODY); }
            if !act.is_empty() && kit::word(ui, "connection-act", act).clicked {
                pressed = Some(if matches!(state, ConnectState::Waiting) { PaneAction::StopConnectionWait } else { PaneAction::Connect(connect.clone()) });
            }
        });
        pressed
    }

    pub fn begin_connection_return(&mut self, id: &str) -> bool {
        if self.returned_login.as_ref().is_some_and(|(active, _)| active.as_ref() == id) { return false; }
        self.returned_login = Some((id.into(), ConnectState::Waiting));
        true
    }

    pub fn finish_connection_return(&mut self, id: &str, state: ConnectState) {
        if let Some((_, current)) = self.returned_login.as_mut().filter(|(active, _)| active.as_ref() == id) { *current = state; }
    }

    pub(crate) fn draw_connection_return(&self, ui: &mut Ui, id: Option<&str>, callback: Option<&str>) -> bool {
        let state = self.returned_login.as_ref().filter(|(active, _)| Some(active.as_ref()) == id).map(|(_, state)| state);
        let (message, trace) = match (callback, state) {
            (Some("denied"), _) => ("The server declined sign-in.", None),
            (Some("expired"), _) => ("This sign-in link expired or was already used.", None),
            (Some("canceled"), _) => ("Sign-in canceled.", None),
            _ if id.is_none_or(|id| !app_core::conversation::valid_id(id)) => return false,
            (_, Some(ConnectState::Connected)) => ("Connection signed in", None),
            (_, Some(ConnectState::Failed(error))) => (if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Sign-in didn't complete." }, error.trace.as_deref()),
            _ => {
                ui.row(Node::row().gap(S[2]).center(), |ui| { kit::working_line(ui); ui.label("Checking sign-in", *META); });
                return false;
            }
        };
        let mut done = false;
        ui.row(Node::row().gap(S[3]).center(), |ui| {
            ui.label_fmt(format_args!("{message} {}", trace.unwrap_or("")), *BODY);
            done = kit::word(ui, "connection-return-done", "Done").clicked;
        });
        done
    }

    #[cfg(feature = "fixtures")]
    pub fn needs_update_fixture(&mut self) { self.git = Some(Err(ErrorKind::NeedsUpdate.into())); }

    pub fn take_action(&mut self) -> Option<PaneAction> { self.action.take() }

    pub(crate) fn draw_memory(&mut self, ui: &mut Ui) {
        ui.label("Memory", Label::TITLE);
        if let Some(error) = &self.memory_read_failure {
            ui.label(if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Couldn't refresh memory" }, Label::CAPTION);
            if let Some(trace) = &error.trace { ui.label(trace, Label::MONO); }
            if ui.button("retry-memory-read", "Retry", &Button::DEFAULT).clicked {
                self.action = Some(PaneAction::ReadMemory);
            }
        }
        if self.memory_pending.is_some() {
            ui.label("Updating memory…", Label::CAPTION);
        }
        let Some(rows) = &self.memory else {
            if self.memory_read_failure.is_none() { ui.label("Memory is unavailable", Label::BODY); }
            return;
        };
        if rows.iter().any(Fact::historical) {
            let label = if self.history {
                "Back to memory"
            } else {
                "Forgotten and replaced"
            };
            if ui.button("memory-history", label, &Button::DEFAULT).clicked {
                self.history = !self.history;
            }
        }
        let mut shown = false;
        for row in rows.iter().filter(|row| row.historical() == self.history) {
            let pending = self.memory_pending.as_ref().filter(|(id, _)| id == &row.id).map(|(_, change)| change);
            if matches!(pending, Some(MemoryChange::Forget | MemoryChange::Dismiss)) {
                continue;
            }
            let text: &str = match pending { Some(MemoryChange::Edit(text)) => text, _ => &row.text };
            let button = Button::DEFAULT.disabled(self.memory_pending.is_some());
            shown = true;
            ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                if row.state == MemoryState::Proposed {
                    ui.label("Proposed", Label::CAPTION);
                }
                ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                    if let Some((_, draft)) = self.editing.as_mut().filter(|(id, _)| id == &row.id)
                    {
                        edit_field(ui, "edit-memory", "Memory", draft);
                        let text = draft.trim();
                        if ui
                            .button(
                                "save-memory",
                                "Save",
                                &Button::DEFAULT.disabled(text.is_empty() || text.chars().count() > 500 || self.memory_pending.is_some()),
                            )
                            .clicked
                        {
                            self.action = Some(PaneAction::Memory(
                                row.id.clone(),
                                MemoryChange::Edit(text.to_owned()),
                            ));
                            self.editing = None;
                        }
                    } else {
                        ui.label(text, Label::BODY);
                    }
                });
                ui.label_fmt(
                    format_args!("{} · {}", row.scope, row.source),
                    Label::CAPTION,
                );
                if row.pinned {
                    ui.label("Pinned", Label::CAPTION);
                }
                if row.state == MemoryState::Forgotten {
                    ui.label("Forgotten", Label::CAPTION);
                }
                if row.state == MemoryState::Replaced {
                    ui.label("Replaced", Label::CAPTION);
                }
                if !row.source_quote.is_empty() {
                    ui.label(&row.source_quote, Label::CAPTION);
                }
                ui.id(pxui::ui::key_of(0, &row.id) ^ 1, |ui| {
                    if let Some((thread, seq)) = &row.origin {
                        if *seq > 0 { ui.label_fmt(format_args!("Source message #{seq}"), Label::CAPTION); }
                        if ui.button("open-memory-source", "Open source thread", &Button::DEFAULT).clicked {
                            self.memory_source = Some(thread.clone());
                        }
                    }
                    if let Some((id, change, error)) = self.memory_failure.as_ref().filter(|(id, _, _)| id == &row.id) {
                        ui.label("Couldn't update this fact", Label::CAPTION);
                        crate::shell::copy_trace(ui, error.trace.as_deref());
                        if ui.button("retry-memory-write", "Retry", &button).clicked {
                            let change = match change {
                                MemoryChange::Forget | MemoryChange::Dismiss | MemoryChange::CheckForgotten => MemoryChange::CheckForgotten,
                                other => other.clone(),
                            };
                            self.action = Some(PaneAction::Memory(id.clone(), change));
                        }
                    }
                    ui.row(Node::row().gap(12.0), |ui| match row.state {
                        MemoryState::Proposed => {
                            if ui.button("approve", "Approve", &button).clicked {
                                self.action =
                                    Some(PaneAction::Memory(row.id.clone(), MemoryChange::Approve));
                            }
                            if ui.button("dismiss", "Dismiss", &button).clicked {
                                self.action =
                                    Some(PaneAction::Memory(row.id.clone(), MemoryChange::Dismiss));
                            }
                        }
                        MemoryState::Active => {
                            if ui.button("edit", "Edit", &button).clicked {
                                self.editing = Some((row.id.clone(), row.text.to_string()));
                            }
                            if ui
                                .button(
                                    "pin",
                                    if row.pinned { "Unpin" } else { "Pin" },
                                    &button,
                                )
                                .clicked
                            {
                                self.action = Some(PaneAction::Memory(
                                    row.id.clone(),
                                    MemoryChange::Pin(!row.pinned),
                                ));
                            }
                            if ui.button("forget", "Forget", &button).clicked {
                                self.action =
                                    Some(PaneAction::Memory(row.id.clone(), MemoryChange::Forget));
                            }
                        }
                        MemoryState::Replaced => {
                            if ui.button("restore", "Restore", &button).clicked {
                                self.action =
                                    Some(PaneAction::Memory(row.id.clone(), MemoryChange::Restore));
                            }
                        }
                        MemoryState::Forgotten => {}
                    });
                });
            });
        }
        if !shown {
            ui.label("No memory entries", Label::BODY);
        }
    }
}

fn edit_field(ui: &mut Ui, key: &'static str, label: &str, value: &mut String) {
    if let Some(edited) = ui
        .text_field(key, value, &TextField::DEFAULT.name(label))
        .changed
    {
        value.clear();
        value.push_str(edited);
    }
}

impl Fact {
    fn historical(&self) -> bool {
        matches!(self.state, MemoryState::Forgotten | MemoryState::Replaced)
    }
}

#[cfg(test)]
#[test]
fn settings_vault_deep_link_opens_the_page_at_its_group() {
    let route = crate::route::parse("agentpack://system/vault?callback=denied").unwrap();
    assert!(matches!(route, crate::Route::System { anchor: Some(anchor), query } if anchor.as_ref() == "vault" && query.callback.as_deref() == Some("denied")));
}
