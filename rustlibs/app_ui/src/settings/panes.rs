use super::{omp::ModelPicker, vault::{ConnectAttempt, ConnectState, SecretForm}};
use app_core::client::{Error, ErrorKind};
use app_core::readers::system_panes::{AGENT_APPROVAL, GitHubIdentityDraft, GitImportCandidate, OmpCatalog, SecretKind, can_share_with_agents};
use pxui::ui::{Node, Segment, Size};
use pxui::{Button, Label, Segmented, TextField, Toggle, Ui};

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
        Some(match anchor {
            "vault" => Self::Vault,
            "git-identities" => Self::Git,
            "connections" => Self::Connections,
            "omp" => Self::Omp,
            "memory" => Self::Memory,
            _ => return None,
        })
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
    pub git: Option<Vec<GitIdentity>>,
    pub connections: Option<Vec<Connection>>,
    pub omp: Option<Vec<OmpSetting>>,
    pub memory: Option<Vec<Fact>>,
    memory_pending: Option<(Box<str>, MemoryChange)>,
    memory_saved: bool,
    memory_source: Option<Box<str>>,
    memory_failure: Option<(Box<str>, MemoryChange, Error)>,
    memory_read_failure: Option<Error>,
    needs_update: [bool; 5],
    history: bool,
    omp_filter: String,
    omp_changed: bool,
    pub omp_models: Option<Result<OmpCatalog, Error>>,
    omp_picker: Option<ModelPicker>,
    omp_pending: Option<(Box<str>, OmpChange)>,
    omp_saved: bool,
    omp_failure: Option<(Box<str>, OmpChange, Error)>,
    omp_read_failure: Option<Error>,
    action: Option<PaneAction>,
    editing: Option<(Box<str>, String)>,
    form: Option<Form>,
    connect: Option<ConnectAttempt>,
    returned_login: Option<(Box<str>, ConnectState)>,
}

pub enum PaneAction {
    Memory(Box<str>, MemoryChange),
    ReadMemory,
    Omp(Box<str>, OmpChange),
    ReadOmp,
    ReadOmpModels,
    OmpSignIn(Box<str>),
    CreateGit {
        label: String,
        name: String,
        email: String,
    },
    DefaultGit(Box<str>),
    DeleteGit(Box<str>),
    DisconnectGitHub(Box<str>),
    GitEmail(Box<str>, Box<str>),
    GitHubStart { target: super::GitHubLoginPurpose, scopes: String },
    GitHubAttach { identity: Box<str>, login: Box<str> },
    GitHubCreate(GitHubIdentityDraft),
    ScanGit,
    ImportGit(Vec<GitImportCandidate>),
    Connect {
        address: Box<str>,
        label: Box<str>,
    },
    StopConnectionWait,
    RemoveConnection(Box<str>),
    SaveSecret {
        kind: SecretKind,
        address: String,
        label: String,
        values: Vec<(String, String)>,
        id: Option<Box<str>>,
        share: bool,
    },
    Approval { credential: Box<str>, module: Box<str>, grant: bool },
}

enum Form {
    Git {
        label: String,
        name: String,
        email: String,
    },
    GitHub { target: super::GitHubLoginPurpose, scopes: String },
    GitImport { choices: Option<Result<Vec<(GitImportCandidate, bool)>, Error>> },
    Connection {
        address: String,
        label: String,
    },
    Secret(SecretForm),
    Approval { credential: Box<str>, module: String },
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

#[derive(Clone)]
pub enum OmpChange {
    Reset,
    Toggle(bool),
    Edit { kind: Box<str>, value: String },
}

pub struct GitIdentity {
    pub id: Box<str>,
    pub label: Box<str>,
    pub name: Box<str>,
    pub email: Box<str>,
    pub default: bool,
    pub github: Option<GitHub>,
    pub fingerprint: Option<Box<str>>,
    pub public_key: Option<Box<str>>,
    pub github_ssh_aliases: Vec<Box<str>>,
}

pub struct GitHub {
    pub login: Box<str>,
    pub connected: bool,
    pub verified_emails: Vec<Box<str>>,
    pub noreply: Box<str>,
    pub scopes: Vec<Box<str>>,
}

pub struct Connection {
    pub id: Box<str>,
    pub label: Box<str>,
    pub kind: ConnectionKind,
    pub status: Box<str>,
    pub server: Option<Box<str>>,
    pub address: Option<Box<str>>,
    pub names: Vec<Box<str>>,
    pub approvals: Vec<Box<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    Oauth,
    Header,
    Env,
}

pub struct OmpSetting {
    pub key: Box<str>,
    pub label: Box<str>,
    pub group: Box<str>,
    pub value: Box<str>,
    pub inherited: Option<Box<str>>,
    pub search: Box<str>,
    pub kind: Box<str>,
    pub editable_value: Option<Box<str>>,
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
        self.set_needs_update(Pane::Memory, matches!(&result, Err(error) if error.kind == ErrorKind::NeedsUpdate));
        match result {
            Err(error) if error.kind == ErrorKind::NeedsUpdate => self.memory_read_failure = None,
            Ok(rows) => {
                self.memory = Some(rows);
                self.memory_read_failure = None;
                if self.memory_saved {
                    self.memory_pending = None;
                    self.memory_saved = false;
                }
            }
            Err(error) => self.memory_read_failure = Some(error),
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
        self.set_needs_update(Pane::Omp, matches!(&result, Err(error) if error.kind == ErrorKind::NeedsUpdate));
        match result {
            Err(error) if error.kind == ErrorKind::NeedsUpdate => self.omp_read_failure = None,
            Ok(rows) => {
                self.omp = Some(rows);
                self.omp_read_failure = None;
                if self.omp_saved {
                    self.omp_pending = None;
                    self.omp_saved = false;
                }
            }
            Err(error) => self.omp_read_failure = Some(error),
        }
    }

    pub fn begin_omp(&mut self, key: Box<str>, change: OmpChange) {
        self.omp_pending = Some((key, change));
        self.omp_saved = false;
        self.omp_failure = None;
    }

    pub fn finish_omp(&mut self, key: &str, result: Result<(), Error>) {
        if self.omp_pending.as_ref().is_none_or(|(id, _)| id.as_ref() != key) {
            return;
        }
        if let Err(error) = result {
            let (key, change) = self.omp_pending.take().unwrap();
            if matches!(error.kind, ErrorKind::InvalidResponse | ErrorKind::Status(400)) {
                if let OmpChange::Edit { value, .. } = &change {
                    self.editing = Some((key.clone(), value.clone()));
                }
            }
            self.omp_failure = Some((key, change, error));
        } else {
            self.omp_saved = true;
        }
    }

    #[cfg(feature = "fixtures")]
    pub fn open_omp_models_fixture(&mut self, older: bool) {
        self.omp_models = Some(if older {
            Err(ErrorKind::NeedsUpdate.into())
        } else {
            Ok(super::omp::catalog_fixture())
        });
        self.omp_picker = Some(ModelPicker::new("modelRoles.default".into(), "Default model".into()));
    }

    pub fn begin_connection(&mut self, address: Box<str>, label: Box<str>) {
        self.connect = Some(ConnectAttempt::new(address, label));
    }

    pub fn connection_state(&mut self, state: ConnectState) {
        if let Some(attempt) = &mut self.connect {
            attempt.state(state);
        }
    }

    pub fn begin_connection_return(&mut self, id: &str) -> bool {
        if self.returned_login.as_ref().is_some_and(|(active, _)| active.as_ref() == id) {
            return false;
        }
        self.returned_login = Some((id.into(), ConnectState::Waiting));
        true
    }

    pub fn finish_connection_return(&mut self, id: &str, state: ConnectState) {
        if let Some((_, current)) = self.returned_login.as_mut().filter(|(active, _)| active.as_ref() == id) {
            *current = state;
        }
    }

    pub(crate) fn draw_connection_return(&self, ui: &mut Ui, id: Option<&str>, callback: Option<&str>) -> bool {
        let feedback = match callback {
            Some("denied") => Some(("The server declined sign-in.", None)),
            Some("expired") => Some(("This sign-in link expired or was already used.", None)),
            Some("canceled") => Some(("Sign-in canceled.", None)),
            _ => None,
        };
        let feedback = if let Some(feedback) = feedback {
            feedback
        } else if let Some(id) = id.filter(|id| app_core::conversation::valid_id(id)) {
            match self.returned_login.as_ref().filter(|(active, _)| active.as_ref() == id).map(|(_, state)| state) {
                Some(ConnectState::Connected) => ("Connection signed in", None),
                Some(ConnectState::Failed(error)) => (
                    if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Couldn't complete the connection" },
                    error.trace.as_deref(),
                ),
                _ => {
                    ui.label("Checking sign-in", Label::BODY);
                    return false;
                }
            }
        } else {
            return false;
        };
        let (message, trace) = feedback;
        let mut done = false;
        ui.row(Node::row().gap(8.0), |ui| {
            ui.label(message, Label::BODY);
            crate::shell::copy_trace(ui, trace);
            done = ui.button("connection-return-done", "Done", &Button::DEFAULT).clicked;
        });
        done
    }

    pub fn stop_connection_wait(&mut self) {
        self.connect = None;
    }

    pub fn git_import_choices(&mut self, choices: Result<Vec<GitImportCandidate>, Error>) {
        if let Some(Form::GitImport { choices: current }) = &mut self.form {
            *current = Some(choices.map(|rows| rows.into_iter().map(|row| (row, false)).collect()));
        }
    }

    #[cfg(feature = "fixtures")]
    pub fn open_secret_fixture(&mut self) {
        self.form = Some(Form::Secret(super::vault::secret_fixture()));
    }

    pub fn set_needs_update(&mut self, pane: Pane, needs_update: bool) {
        self.needs_update[pane as usize] = needs_update;
        if !needs_update { return; }
        match pane {
            Pane::Git => {
                self.git = None;
                if matches!(self.form, Some(Form::Git { .. } | Form::GitHub { .. })) { self.form = None; }
            }
            Pane::Connections => {
                self.connections = None;
                if matches!(self.form, Some(Form::Connection { .. } | Form::Secret(_) | Form::Approval { .. })) { self.form = None; }
            }
            Pane::Omp => self.omp = None,
            Pane::Memory => self.memory = None,
            Pane::Vault => (),
        }
    }

    fn unavailable(&self, ui: &mut Ui, pane: Pane, fallback: &'static str) {
        ui.label(if self.needs_update[pane as usize] { "Needs update" } else { fallback }, Label::BODY);
    }

    pub fn take_action(&mut self) -> Option<PaneAction> {
        self.action.take()
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, pane: Pane, connection: Option<&str>) -> Option<Pane> {
        if pane == Pane::Memory {
            self.draw_memory(ui);
            return None;
        }
        const PANES: [Pane; 4] = [Pane::Vault, Pane::Git, Pane::Connections, Pane::Omp];
        const LABELS: [Segment; 4] = [
            Segment::new("Vault"),
            Segment::new("Git identities"),
            Segment::new("Connections"),
            Segment::new("Oh My Pi"),
        ];
        let selected = PANES.iter().position(|item| *item == pane);
        let choice = ui.segmented(
            "settings-pane",
            &LABELS,
            selected,
            &Segmented::DEFAULT.name("Settings panes"),
        );
        match pane {
            Pane::Vault => {
                ui.label("Vault", Label::TITLE);
                self.draw_git(ui);
                self.draw_connections(ui, true, None);
            }
            Pane::Git => self.draw_git(ui),
            Pane::Connections => self.draw_connections(ui, false, connection),
            Pane::Omp => self.draw_omp(ui),
            Pane::Memory => unreachable!(),
        }
        self.draw_form(ui);
        choice
            .chosen
            .filter(|chosen| Some(*chosen) != selected)
            .map(|chosen| PANES[chosen])
    }

    fn draw_git(&mut self, ui: &mut Ui) {
        ui.label("Git identities", Label::TITLE);
        let Some(rows) = &self.git else {
            self.unavailable(ui, Pane::Git, "Git identities are unavailable");
            return;
        };
        if rows.is_empty() {
            ui.label("No Git identities", Label::BODY);
        }
        if ui.button("add-github-identity", "Add GitHub identity", &Button::DEFAULT).clicked {
            self.form = Some(Form::GitHub { target: super::GitHubLoginPurpose::Create, scopes: String::new() });
        }
        if ui.button("import-git-identity", "Import from machines…", &Button::DEFAULT).clicked {
            self.form = Some(Form::GitImport { choices: None });
            self.action = Some(PaneAction::ScanGit);
        }
        if ui
            .button("add-identity", "Add Git identity", &Button::DEFAULT)
            .clicked
        {
            self.form = Some(Form::Git {
                label: String::new(),
                name: String::new(),
                email: String::new(),
            });
        }
        for row in rows {
            ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                ui.label(&row.label, Label::BODY);
                ui.label_fmt(format_args!("{} <{}>", row.name, row.email), Label::CAPTION);
                if row.default {
                    ui.label("Default", Label::CAPTION);
                }
                if let Some(github) = &row.github {
                    ui.label_fmt(format_args!("@{}", github.login), Label::CAPTION);
                    ui.label(if github.connected { "Shared with enrolled machines" } else { "GitHub disconnected" }, Label::CAPTION);
                    for scope in &github.scopes {
                        ui.label(scope, Label::MONO);
                    }
                }
                for alias in &row.github_ssh_aliases {
                    ui.label_fmt(format_args!("SSH alias {alias}"), Label::CAPTION);
                }
                ui.label(row.status(), Label::CAPTION);
                if let Some(fingerprint) = &row.fingerprint {
                    ui.label(fingerprint, Label::CAPTION);
                }
                ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                    if let Some(key) = &row.public_key {
                        if ui.button("copy-key", "Copy public key", &Button::DEFAULT).clicked {
                            let _ = ui.request_clipboard_write(key);
                        }
                    }
                    let connected = row.github.as_ref().is_some_and(|github| github.connected);
                    let label = if connected { "Update GitHub permissions…" } else { "Sign in to GitHub…" };
                    if ui.button("github-scopes", label, &Button::DEFAULT).clicked {
                        let scopes = row.github.as_ref().filter(|github| !github.scopes.is_empty()).map_or_else(
                            || "read:packages".to_owned(),
                            |github| github.scopes.iter().map(AsRef::as_ref)
                                .filter(|scope| !app_core::readers::system_panes::BASE_GITHUB_SCOPES.contains(scope))
                                .collect::<Vec<_>>().join(", "),
                        );
                        self.form = Some(Form::GitHub { target: super::GitHubLoginPurpose::Existing(row.id.clone()), scopes });
                    }
                    if connected && ui.button("disconnect-github", "Disconnect GitHub…", &Button::DEFAULT).clicked {
                        self.action = Some(PaneAction::DisconnectGitHub(row.id.clone()));
                    }
                    if let Some(github) = row.github.as_ref().filter(|github| !github.noreply.is_empty() && row.status() == "Not verified") {
                        if ui.button("use-noreply", "Use verified noreply email", &Button::DEFAULT).clicked {
                            self.action = Some(PaneAction::GitEmail(row.id.clone(), github.noreply.clone()));
                        }
                    }
                    ui.row(Node::row().gap(12.0), |ui| {
                        if ui
                            .button(
                                "default",
                                if row.default {
                                    "Clear default"
                                } else {
                                    "Use by default"
                                },
                                &Button::DEFAULT,
                            )
                            .clicked
                        {
                            self.action = Some(PaneAction::DefaultGit(if row.default {
                                Box::default()
                            } else {
                                row.id.clone()
                            }));
                        }
                        if ui
                            .button("delete", "Delete identity", &Button::DEFAULT)
                            .clicked
                        {
                            self.action = Some(PaneAction::DeleteGit(row.id.clone()));
                        }
                    });
                });
            });
        }
    }

    fn draw_connections(&mut self, ui: &mut Ui, secrets: bool, selected: Option<&str>) {
        ui.label(
            if secrets { "Secrets" } else { "Connections" },
            Label::TITLE,
        );
        let Some(rows) = &self.connections else {
            self.unavailable(ui, Pane::Connections,
                if secrets {
                    "Secrets are unavailable"
                } else {
                    "Connections are unavailable"
                },
            );
            return;
        };
        let connecting = self.connect.as_ref().is_some_and(ConnectAttempt::busy);
        if !secrets
            && ui
                .button("add-connection", "Add connection", &Button::DEFAULT.disabled(connecting))
                .clicked
        {
            self.form = Some(Form::Connection {
                address: String::new(),
                label: String::new(),
            });
        }
        if secrets {
            if ui.button("add-secret", "Add secret", &Button::DEFAULT).clicked {
                self.form = Some(Form::Secret(SecretForm::new(SecretKind::Variable)));
            }
        } else {
            if ui.button("add-token-header", "Add token header", &Button::DEFAULT).clicked {
                self.form = Some(Form::Secret(SecretForm::new(SecretKind::Header)));
            }
            if let Some(attempt) = &self.connect {
                attempt.draw(ui, &mut self.action);
            }
        }
        let mut shown = false;
        for row in rows
            .iter()
            .filter(|row| (row.kind == ConnectionKind::Env) == secrets)
        {
            shown = true;
            ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                let label = if selected == Some(row.id.as_ref()) { Label::BODY.bold() } else { Label::BODY };
                ui.label(&row.label, label);
                if let Some(server) = &row.server {
                    ui.label(server, Label::CAPTION);
                }
                ui.label(row.status_label(), Label::CAPTION);
                for name in &row.names {
                    ui.label(name, Label::CAPTION);
                }
                if secrets {
                    ui.label(secret_reach(&row.approvals), Label::CAPTION);
                }
                ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                    if secrets {
                        let shared = row.approvals.iter().any(|module| module.as_ref() == AGENT_APPROVAL);
                        let blocked = !shared && row.names.iter().any(|name| !can_share_with_agents(name));
                        if ui.toggle("agent-approval", "Give to agents", shared, &Toggle::DEFAULT.disabled(blocked)).changed {
                            self.action = Some(PaneAction::Approval {
                                credential: row.id.clone(), module: AGENT_APPROVAL.into(), grant: !shared,
                            });
                        }
                    }
                    for module in row.approvals.iter().filter(|module| module.as_ref() != AGENT_APPROVAL) {
                        ui.row(Node::row().gap(8.0), |ui| {
                            ui.label(module, Label::CAPTION);
                            if ui.button(pxui::ui::key_of(0, module), "Revoke access", &Button::DEFAULT).clicked {
                                self.action = Some(PaneAction::Approval {
                                    credential: row.id.clone(), module: module.clone(), grant: false,
                                });
                            }
                        });
                    }
                    if ui.button("grant-module", "Grant module access…", &Button::DEFAULT).clicked {
                        self.form = Some(Form::Approval { credential: row.id.clone(), module: String::new() });
                    }
                    ui.row(Node::row().gap(12.0), |ui| {
                        if let Some(address) = row
                            .address
                            .as_ref()
                            .filter(|_| row.kind == ConnectionKind::Oauth)
                        {
                            if ui
                                .button("reconnect", "Reconnect", &Button::DEFAULT.disabled(connecting))
                                .clicked
                            {
                                self.action = Some(PaneAction::Connect {
                                    address: address.clone(),
                                    label: row.label.clone(),
                                });
                            }
                        }
                        if ui.button("remove", "Remove", &Button::DEFAULT).clicked {
                            self.action = Some(PaneAction::RemoveConnection(row.id.clone()));
                        }
                        if row.kind != ConnectionKind::Oauth
                            && ui.button("replace-values", "Replace values…", &Button::DEFAULT).clicked
                        {
                            self.form = Some(Form::Secret(SecretForm::replace(row)));
                        }
                    });
                });
            });
        }
        if !shown {
            ui.label(
                if secrets {
                    "No stored secrets"
                } else {
                    "No connections"
                },
                Label::BODY,
            );
        }
    }

    fn draw_form(&mut self, ui: &mut Ui) {
        let Some(form) = &mut self.form else {
            return;
        };
        let mut action = None;
        match form {
            Form::Secret(secret) => action = secret.draw(ui),
            Form::Approval { credential, module } => {
                ui.label("Grant module access", Label::TITLE);
                ui.label("Module ID", Label::BODY);
                edit_field(ui, "approve-module", "Module ID", module);
                let module = module.trim();
                let invalid = module.is_empty() || module == AGENT_APPROVAL;
                if ui.button("save-approval", "Grant access", &Button::DEFAULT.disabled(invalid)).clicked {
                    action = Some(PaneAction::Approval { credential: credential.clone(), module: module.into(), grant: true });
                }
            }
            Form::Git { label, name, email } => {
                ui.label("Add Git identity", Label::TITLE);
                ui.label("Label", Label::BODY);
                edit_field(ui, "git-label", "Label", label);
                ui.label("Author name", Label::BODY);
                edit_field(ui, "git-name", "Author name", name);
                ui.label("Email", Label::BODY);
                edit_field(ui, "git-email", "Email", email);
                let ready = !name.trim().is_empty()
                    && email
                        .trim()
                        .split_once('@')
                        .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty());
                if ui
                    .button(
                        "create-git",
                        "Create identity",
                        &Button::DEFAULT.disabled(!ready),
                    )
                    .clicked
                {
                    action = Some(PaneAction::CreateGit {
                        label: label.trim().into(),
                        name: name.trim().into(),
                        email: email.trim().into(),
                    });
                }
            }
            Form::GitHub { target, scopes } => {
                ui.label("GitHub permissions", Label::TITLE);
                ui.label("Repository, organization, gist, public key, signing key, and email permissions are required", Label::CAPTION);
                ui.label("Additional scopes", Label::BODY);
                edit_field(ui, "github-extra-scopes", "Additional scopes", scopes);
                if ui.button("start-github-login", "Start GitHub sign-in", &Button::DEFAULT).clicked {
                    action = Some(PaneAction::GitHubStart { target: target.clone(), scopes: std::mem::take(scopes) });
                }
            }
            Form::GitImport { choices } => {
                ui.label("Import Git identities", Label::TITLE);
                match choices {
                    None => { ui.label("Checking machines…", Label::CAPTION); }
                    Some(Err(error)) => {
                        ui.label(if error.kind == ErrorKind::NeedsUpdate { "Needs update" } else { "Couldn't read Git settings" }, Label::CAPTION);
                        if ui.button("retry-git-scan", "Retry", &Button::DEFAULT).clicked {
                            *choices = None;
                            self.action = Some(PaneAction::ScanGit);
                        }
                    }
                    Some(Ok(rows)) => {
                        if rows.is_empty() { ui.label("No new identities found", Label::BODY); }
                        for (row, selected) in rows.iter_mut() {
                            ui.id(pxui::ui::key_of(0, &row.email), |ui| {
                                if ui.toggle("pick-git-import", &row.name, *selected, &Toggle::DEFAULT).changed { *selected = !*selected; }
                                ui.label(&row.email, Label::CAPTION);
                                ui.label(&row.machine, Label::CAPTION);
                                if *selected && !row.keys.is_empty() {
                                    if ui.button("import-no-key", "Without SSH key", &Button::DEFAULT.selected(row.key.is_none())).clicked {
                                        row.key = None;
                                    }
                                    for (index, key) in row.keys.iter().enumerate() {
                                        if ui.button(index as u64, &key.label, &Button::DEFAULT.selected(row.key == Some(index))).clicked {
                                            row.key = Some(index);
                                        }
                                    }
                                }
                            });
                        }
                        if ui.button("apply-git-import", "Import", &Button::DEFAULT.disabled(!rows.iter().any(|(_, checked)| *checked))).clicked {
                            action = Some(PaneAction::ImportGit(rows.iter().filter(|(_, checked)| *checked).map(|(row, _)| row.clone()).collect()));
                        }
                    }
                }
            }
            Form::Connection { address, label } => {
                ui.label("Add connection", Label::TITLE);
                ui.label("Alias", Label::BODY);
                edit_field(ui, "connection-label", "Alias", label);
                ui.label("Server URL", Label::BODY);
                edit_field(ui, "connection-address", "Server URL", address);
                if ui
                    .button(
                        "connect",
                        "Sign in",
                        &Button::DEFAULT.disabled(address.trim().is_empty()),
                    )
                    .clicked
                {
                    action = Some(PaneAction::Connect {
                        address: address.trim().into(),
                        label: label.trim().into(),
                    });
                }
            }
        }
        if ui.button("cancel-form", "Cancel", &Button::DEFAULT).clicked || action.is_some() {
            self.form = None;
        }
        if action.is_some() {
            self.action = action;
        }
    }

    fn draw_omp(&mut self, ui: &mut Ui) {
        ui.label("Oh My Pi", Label::TITLE);
        if let Some(error) = &self.omp_read_failure {
            ui.label("Couldn't refresh Oh My Pi settings", Label::CAPTION);
            if let Some(trace) = &error.trace { ui.label(trace, Label::MONO); }
            if ui.button("retry-omp-read", "Retry", &Button::DEFAULT).clicked {
                self.action = Some(PaneAction::ReadOmp);
            }
        }
        let Some(rows) = &self.omp else {
            self.unavailable(ui, Pane::Omp, "Oh My Pi settings are unavailable");
            return;
        };
        if let Some(value) = ui
            .text_field(
                "omp-filter",
                &self.omp_filter,
                &TextField::SEARCH.name("Search Oh My Pi settings"),
            )
            .changed
        {
            self.omp_filter.clear();
            self.omp_filter.push_str(value);
            self.omp_filter.make_ascii_lowercase();
        }
        if ui
            .toggle(
                "omp-changed",
                "Changed settings",
                self.omp_changed,
                &pxui::Toggle::DEFAULT,
            )
            .changed
        {
            self.omp_changed = !self.omp_changed;
        }
        let mut last_group = "";
        let mut shown = false;
        for row in rows
            .iter()
            .filter(|row| row.matches(&self.omp_filter, self.omp_changed))
        {
            shown = true;
            if row.group.as_ref() != last_group {
                ui.label(&row.group, Label::CAPTION);
                last_group = &row.group;
            }
            ui.row(Node::row().gap(12.0), |ui| {
                ui.label(&row.label, Label::BODY);
                ui.id(pxui::ui::key_of(0, &row.key), |ui| {
                    let pending = self.omp_pending.as_ref().filter(|(key, _)| key == &row.key).map(|(_, change)| change);
                    let current = match pending {
                        Some(OmpChange::Reset) => row.inherited.as_deref().unwrap_or(&row.value),
                        Some(OmpChange::Toggle(on)) => if *on { "On" } else { "Off" },
                        Some(OmpChange::Edit { value, .. }) => value,
                        None => &row.value,
                    };
                    let busy = self.omp_pending.is_some();
                    let button = Button::DEFAULT.disabled(busy);
                    if row.kind.as_ref() == "boolean" {
                        let on = current == "On";
                        if ui
                            .toggle("value", current, on, &pxui::Toggle::DEFAULT.disabled(busy))
                            .changed
                        {
                            self.action =
                                Some(PaneAction::Omp(row.key.clone(), OmpChange::Toggle(!on)));
                        }
                    } else if let Some((_, draft)) =
                        self.editing.as_mut().filter(|(id, _)| id == &row.key)
                    {
                        edit_field(ui, "omp-value", &row.label, draft);
                        if ui.button("save-omp", "Save", &button).clicked {
                            self.action = Some(PaneAction::Omp(
                                row.key.clone(),
                                OmpChange::Edit {
                                    kind: row.kind.clone(),
                                    value: draft.clone(),
                                },
                            ));
                            self.editing = None;
                        }
                    } else {
                        ui.label(current, Label::BODY);
                        if let Some(peer) = self.omp_models.as_ref().and_then(|result| result.as_ref().ok())
                            .filter(|_| row.key.starts_with("modelRoles."))
                            .and_then(|catalog| super::omp::availability(catalog, current)) {
                            super::omp::draw_availability(ui, peer, &mut self.action);
                        }
                        if row.key.starts_with("modelRoles.") && ui.button("browse-omp-models", "Browse models", &button).clicked {
                            self.omp_picker = Some(ModelPicker::new(row.key.clone(), row.label.clone()));
                            if self.omp_models.is_none() {
                                self.action = Some(PaneAction::ReadOmpModels);
                            }
                        }
                        if let Some(value) = &row.editable_value {
                            if ui.button("edit-omp", "Edit", &button).clicked {
                                self.editing = Some((row.key.clone(), value.to_string()));
                            }
                        }
                    }
                    if row.inherited.is_some()
                        && ui.button("reset-omp", "Reset", &button).clicked
                    {
                        self.action = Some(PaneAction::Omp(row.key.clone(), OmpChange::Reset));
                    }
                    if pending.is_some() {
                        ui.label("Updating value…", Label::CAPTION);
                    }
                    if let Some((key, change, error)) = self.omp_failure.as_ref().filter(|(key, _, _)| key == &row.key) {
                        if matches!(error.kind, ErrorKind::InvalidResponse | ErrorKind::Status(400)) {
                            ui.label_fmt(format_args!("Enter a valid {} value", row.kind), Label::CAPTION);
                        } else {
                            ui.label("Couldn't save this setting", Label::CAPTION);
                            if let Some(trace) = &error.trace { ui.label(trace, Label::MONO); }
                            if ui.button("retry-omp-write", "Retry", &button).clicked {
                                self.action = Some(PaneAction::Omp(key.clone(), change.clone()));
                            }
                        }
                    }
                });
                if let Some(inherited) = &row.inherited {
                    ui.label_fmt(
                        format_args!("Set for every machine · replaces {inherited}"),
                        Label::CAPTION,
                    );
                }
            });
        }
        if !shown {
            ui.label("No matching settings", Label::BODY);
        }
        if self.omp_picker.as_mut().is_some_and(|picker| picker.draw(ui, self.omp_models.as_ref(), &mut self.action)) {
            self.omp_picker = None;
        }
    }

    fn draw_memory(&mut self, ui: &mut Ui) {
        ui.label("Memory", Label::TITLE);
        if let Some(error) = &self.memory_read_failure {
            ui.label("Couldn't refresh memory", Label::CAPTION);
            if let Some(trace) = &error.trace { ui.label(trace, Label::MONO); }
            if ui.button("retry-memory-read", "Retry", &Button::DEFAULT).clicked {
                self.action = Some(PaneAction::ReadMemory);
            }
        }
        if self.memory_pending.is_some() {
            ui.label("Updating memory…", Label::CAPTION);
        }
        let Some(rows) = &self.memory else {
            self.unavailable(ui, Pane::Memory, "Memory is unavailable");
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

impl GitIdentity {
    fn status(&self) -> &'static str {
        if self.github.as_ref().is_some_and(|github| {
            github.noreply != self.email && !github.verified_emails.contains(&self.email)
        }) {
            "Not verified"
        } else if self.fingerprint.is_none() {
            "No key"
        } else {
            "Ready"
        }
    }
}

impl Connection {
    fn status_label(&self) -> &'static str {
        match self.kind {
            ConnectionKind::Oauth if self.status.as_ref() == "needs_login" => "Needs sign-in",
            ConnectionKind::Oauth => "Signed in",
            ConnectionKind::Header => "Token header",
            ConnectionKind::Env => "Variable",
        }
    }
}

fn secret_reach(approvals: &[Box<str>]) -> &'static str {
    if approvals
        .iter()
        .any(|module| module.as_ref() == "agentpack:agents")
    {
        "MCP servers · agents"
    } else {
        "MCP servers"
    }
}

impl OmpSetting {
    fn matches(&self, search: &str, changed: bool) -> bool {
        self.key.as_ref() != "modelRoleStorage"
            && (!changed || self.inherited.is_some())
            && search
                .split_whitespace()
                .all(|word| self.search.contains(word))
    }
}

impl Fact {
    fn historical(&self) -> bool {
        matches!(self.state, MemoryState::Forgotten | MemoryState::Replaced)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_git_verification_accepts_the_noreply_address() {
        let mut row = GitIdentity {
            id: "fixture-git".into(),
            label: "Work".into(),
            name: "Fixture".into(),
            email: "work@example.test".into(),
            default: false,
            fingerprint: Some("fixture".into()),
            public_key: None,
            github_ssh_aliases: Vec::new(),
            github: Some(GitHub {
                login: "fixture".into(),
                connected: true,
                verified_emails: vec!["verified@example.test".into()],
                noreply: "fixture@noreply.example.test".into(),
                scopes: Vec::new(),
            }),
        };
        assert_eq!(row.status(), "Not verified");
        row.email = "fixture@noreply.example.test".into();
        assert_eq!(row.status(), "Ready");
        row.fingerprint = None;
        assert_eq!(row.status(), "No key");
    }

    #[test]
    fn settings_secret_scope_names_agent_access_only_when_approved() {
        assert_eq!(secret_reach(&[]), "MCP servers");
        assert_eq!(
            secret_reach(&["agentpack:agents".into()]),
            "MCP servers · agents"
        );
    }

    #[test]
    fn settings_omp_rejected_reset_restores_the_network_value() {
        use pxui::{FrameIn, Role, testing};

        let mut panes = super::super::panes_fixture();
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let frame = FrameIn::new(900.0, 900.0);
        panes.begin_omp("git.enabled".into(), OmpChange::Reset);
        ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Omp, None); }).unwrap();
        assert!(testing::find(&ui, Role::Label, "Updating value…").is_some());
        panes.finish_omp("git.enabled", Err(ErrorKind::Unreachable.into()));
        ui.frame(&frame, &mut |ui| { panes.draw(ui, Pane::Omp, None); }).unwrap();
        assert_eq!(panes.omp.as_ref().unwrap()[0].value.as_ref(), "Off");
        assert!(testing::find(&ui, Role::Button, "Retry").is_some());
    }

    #[test]
    fn settings_omp_search_matches_all_words_and_can_hide_inherited_rows() {
        let panes = super::super::panes_fixture();
        let mut rows = panes.omp.unwrap().into_iter();
        let mut git = rows.next().unwrap();
        let vim = rows.next().unwrap();
        assert!(git.matches("git branch", true));
        assert!(!git.matches("git missing", false));
        assert!(vim.matches("vim", false));
        assert!(!vim.matches("vim", true));
        git.key = "modelRoleStorage".into();
        assert!(!git.matches("", false));
    }

    #[test]
    fn settings_vault_deep_link_opens_the_pane() {
        let route = crate::route::parse("agentpack://system/vault?callback=denied").unwrap();
        assert!(
            matches!(route, crate::Route::System { anchor: Some(anchor), query } if anchor.as_ref() == "vault" && query.callback.as_deref() == Some("denied"))
        );
    }
}
