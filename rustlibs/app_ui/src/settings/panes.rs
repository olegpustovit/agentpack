//! What the Vault, Oh My Pi and Memory read and change, and Memory's own page.
use super::*;
use super::omp::View;
mod memory;
use app_core::readers::system_panes::{GitHubIdentityDraft, GitImportCandidate, OmpCatalog, SecretKind};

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
    /// Remote servers projects installed.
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
    pub(crate) history: bool,
    memory_edit: Option<memory::Edit>,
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
    RenameConnection(Box<str>, Box<str>),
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

/// Something the agents remember, with every word its row can show.
pub struct Fact {
    pub id: Box<str>,
    pub text: Box<str>,
    /// Who proposes it, and for whom.
    pub lead: Option<Box<str>>,
    /// The thread it came from, as ID and title.
    pub from: Option<(Box<str>, Box<str>)>,
    /// Its line before and after the word that says it is pinned.
    pub meta: [Box<str>; 2],
    /// Its scope and source, as a thread shows it.
    pub line: Box<str>,
    pub scope: Box<str>,
    pub scope_id: Box<str>,
    pub author: Box<str>,
    /// The fact it replaced.
    pub supersedes: Box<str>,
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
                if self.omp_models.is_none() { self.act(PaneAction::ReadOmpModels); }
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

    /// Installed servers nobody signed in to.
    pub(super) fn unsigned(&self) -> impl Iterator<Item = &Installed> {
        let stored = self.connections.as_ref().and_then(|rows| rows.as_ref().ok());
        self.installed.iter().filter(move |server| stored.is_some_and(|rows| rows.iter().all(|row| row.address.as_ref() != Some(&server.address))))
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
                let why = if error.message.is_empty() { ledger::reason(&error.error) } else { &error.message };
                ledger::note_refused(ui, format_args!("Couldn't complete the connection. {why} {}", error.error.trace.as_deref().unwrap_or("")));
                ("", "Try again")
            }
            ConnectState::Waiting => ("Finish signing in in your browser", "Stop waiting"),
            _ => ("Opening sign-in", ""),
        };
        let mut pressed = None;
        ui.row(FIT.gap(S[3]).align(Align::Center), |ui| {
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
            (_, Some(ConnectState::Failed(error))) => (if error.error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Sign-in didn't complete." }, error.error.trace.as_deref()),
            _ => {
                ui.row(FIT.gap(S[2]).align(Align::Center), |ui| { kit::working_line(ui); ui.label("Checking sign-in", *META); });
                return false;
            }
        };
        let mut done = false;
        ui.row(FIT.gap(S[3]).align(Align::Center), |ui| {
            ui.label(message, *BODY);
            if let Some(trace) = trace { ui.label(trace, *META); }
            done = kit::word(ui, "connection-return-done", "Done").clicked;
        });
        done
    }

    #[cfg(feature = "fixtures")]
    pub fn needs_update_fixture(&mut self) { self.git = Some(Err(ErrorKind::NeedsUpdate.into())); }

    pub fn take_action(&mut self) -> Option<PaneAction> { self.action.take() }
}

impl Fact {
    fn historical(&self) -> bool { matches!(self.state, MemoryState::Forgotten | MemoryState::Replaced) }
}

#[cfg(test)]
#[test]
fn settings_vault_deep_link_opens_the_page_at_its_group() {
    let route = crate::route::parse("agentpack://system/vault?callback=denied").unwrap();
    assert!(matches!(route, crate::Route::System { anchor: Some(anchor), query } if anchor.as_ref() == "vault" && query.callback.as_deref() == Some("denied")));
}
