use app_core::client::{Error, ErrorKind};
use app_core::readers::settings::DefaultSetting;
use pxui::ui::{Node, Size};
use pxui::{Button, Label, TextField, Toggle, Ui};

mod defaults;
mod panes;
pub use panes::{
    Connection, ConnectionKind, Fact, GitHub, GitIdentity, MemoryChange, MemoryState, OmpChange,
    OmpSetting, Pane, PaneAction, Panes,
};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::{panes_fixture, settings_fixture};

#[derive(Default)]
pub struct Settings {
    pub account: Option<Box<str>>,
    pub agents: Option<Vec<Agent>>,
    pub notifications: Option<Notifications>,
    pub network: Option<Network>,
    pub login: Option<Login>,
    pub defaults: defaults::Defaults,
    login_check: Option<Error>,
    chat_login: Option<(Box<str>, AgentTarget)>,
    pub panes: Panes,
    pasted: String,
    public_address: String,
    action: Option<Action>,
    confirmation: Option<Action>,
}

pub struct Agent {
    pub harness: Box<str>,
    pub name: Box<str>,
    pub node: Option<Box<str>>,
    pub signed_in: bool,
    pub check_required: bool,
    pub methods: Vec<(Box<str>, Box<str>)>,
    pub sign_out: bool,
}

pub struct Login {
    pub target: AgentTarget,
    pub id: Box<str>,
    pub state: LoginState,
    pub url: Box<str>,
    pub code: Box<str>,
    pub input: LoginInput,
    pub expires: Option<Box<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    Waiting,
    Done,
    Failed,
    Expired,
}

pub enum LoginInput {
    None,
    Code,
    Address,
}

pub struct Notifications {
    pub kind: NotificationKind,
    pub enabled: bool,
    pub changing: bool,
    pub can_test: bool,
    pub status: &'static str,
    pub local_preferences: Option<[bool; 2]>,
    pub test: NotificationTest,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationTest {
    #[default]
    Idle,
    Pending,
    Sent,
}

pub enum NotificationKind {
    Local,
    Push,
}

pub struct Network {
    pub can_manage: bool,
    pub sharing: bool,
    pub public: Option<Public>,
}

pub struct Public {
    pub enabled: bool,
    pub pinned: bool,
    pub origin: Option<Box<str>>,
    pub candidate: Option<Box<str>>,
    pub catch_all: bool,
    pub verified: Option<(Box<str>, Box<str>)>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentTarget {
    pub harness: Box<str>,
    pub node: Option<Box<str>>,
}

pub enum Action {
    SignOut,
    SignOutEverywhere,
    Start(AgentTarget, Box<str>),
    Paste(AgentTarget, Box<str>, String),
    Cancel(AgentTarget, Box<str>),
    AgentSignOut(AgentTarget),
    CheckAgents,
    CheckLogin,
    ReadDefaults,
    ChangeDefault(DefaultSetting, bool),
    OpenLogin(Box<str>),
    Notifications(bool),
    LocalNotification(app_core::notify::Kind, bool),
    TestNotification,
    Sharing(bool),
    CheckPublic(Box<str>),
    EnablePublic(Box<str>),
    DisablePublic,
    Pane(PaneAction),
}

impl Settings {
    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    pub(crate) fn confirmation(&self) -> Option<(&'static str, &'static str)> {
        match self.confirmation.as_ref()? {
            Action::SignOutEverywhere => Some(("Sign out everywhere?", "This signs your account out on every device.")),
            Action::AgentSignOut(_) => Some(("Sign this agent out?", "New chats stop using this sign-in on its machine. Running chats keep their session until they stop.")),
            Action::Pane(PaneAction::Memory(_, MemoryChange::Forget)) => Some(("Forget this memory?", "The agent stops seeing this memory in future turns.")),
            Action::Pane(PaneAction::DeleteGit(_)) => Some(("Delete this Git identity?", "Its project bindings are removed. Chats started with the identity keep it until they restart.")),
            Action::Pane(PaneAction::RemoveConnection(_)) => Some(("Remove this Vault entry?", "New agent sessions lose access on every enrolled machine.")),
            _ => None,
        }
    }

    pub(crate) fn confirm(&mut self, confirmed: bool) {
        let action = self.confirmation.take();
        if confirmed {
            self.action = action;
        }
    }

    pub fn set_chat_login(&mut self, session: &str, target: &AgentTarget) {
        self.set_login(None);
        self.chat_login = Some((session.into(), target.clone()));
    }

    pub(crate) fn draw_chat_login(&mut self, ui: &mut Ui, node: &str, session: &str) {
        if self.chat_login.as_ref().is_some_and(|(id, target)| {
            id.as_ref() == session
                && target.node.as_deref() == Some(node)
                && self
                    .login
                    .as_ref()
                    .is_some_and(|login| login.target == *target)
        }) {
            self.draw_login(ui);
        }
    }

    fn draw_login(&mut self, ui: &mut Ui) {
        if let Some(login) = &self.login {
            ui.column(Node::column().w(Size::Grow).gap(8.0), |ui| {
                login.draw(ui, &mut self.pasted, &mut self.action);
                if let Some(error) = &self.login_check {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label("Couldn't check the sign-in", Label::CAPTION);
                        if let Some(trace) = &error.trace {
                            ui.label(trace, Label::MONO);
                        }
                        if ui.button("check-login", "Retry", &Button::DEFAULT).clicked {
                            self.action = Some(Action::CheckLogin);
                        }
                    });
                }
            });
        }
    }

    pub fn set_login(&mut self, login: Option<Login>) {
        if self.login.as_ref().map(|login| &login.id) != login.as_ref().map(|login| &login.id)
            || login
                .as_ref()
                .is_some_and(|login| login.state != LoginState::Waiting)
        {
            self.pasted.clear();
        }
        self.login = login;
        self.login_check = None;
    }

    pub fn login_check_failed(&mut self, error: Error) {
        if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404 | 410)) {
            if let Some(mut login) = self.login.take() {
                login.state = LoginState::Expired;
                login.code = Box::default();
                login.url = Box::default();
                login.expires = None;
                self.set_login(Some(login));
            }
        } else {
            self.login_check = Some(error);
        }
    }

    pub(crate) fn collect_pane_action(&mut self) {
        if let Some(action) = self.panes.take_action() {
            if matches!(
                action,
                PaneAction::Memory(_, MemoryChange::Forget)
                    | PaneAction::DeleteGit(_)
                    | PaneAction::RemoveConnection(_)
            ) {
                self.confirmation = Some(Action::Pane(action));
            } else {
                self.action = Some(Action::Pane(action));
            }
        }
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui) {
        ui.label("Settings", Label::TITLE);
        if self.account.is_none()
            && self.agents.is_none()
            && self.notifications.is_none()
            && self.network.is_none()
        {
            ui.label("Settings are unavailable", Label::BODY);
        }
        if let Some(email) = &self.account {
            ui.label("Account", Label::TITLE);
            ui.label(email, Label::BODY);
            ui.row(Node::row().gap(12.0), |ui| {
                if ui.button("sign-out", "Sign out", &Button::DEFAULT).clicked {
                    self.action = Some(Action::SignOut);
                }
                if ui
                    .button("sign-out-all", "Sign out everywhere", &Button::DEFAULT)
                    .clicked
                {
                    self.confirmation = Some(Action::SignOutEverywhere);
                }
            });
        }
        if let Some(agents) = &self.agents {
            ui.label("Agent sign-ins", Label::TITLE);
            if agents.iter().any(|agent| agent.check_required)
                && ui
                    .button("check-agents", "Check sign-ins", &Button::DEFAULT)
                    .clicked
            {
                self.action = Some(Action::CheckAgents);
            }
            for agent in agents {
                let key = pxui::ui::key_of(0, agent.node.as_deref().unwrap_or(""));
                ui.id(pxui::ui::key_of(key, &agent.harness), |ui| {
                    ui.row(Node::row().gap(12.0), |ui| {
                        ui.label(&agent.name, Label::BODY);
                        ui.label(
                            if agent.signed_in {
                                "Signed in"
                            } else if agent.check_required {
                                "Not checked"
                            } else {
                                "Not signed in"
                            },
                            Label::CAPTION,
                        );
                        for (method, label) in &agent.methods {
                            if ui
                                .button(pxui::ui::key_of(0, method), label, &Button::DEFAULT)
                                .clicked
                            {
                                self.chat_login = None;
                                self.action = Some(Action::Start(agent.target(), method.clone()));
                            }
                        }
                        if agent.signed_in
                            && agent.sign_out
                            && ui
                                .button("agent-sign-out", "Sign out", &Button::DEFAULT)
                                .clicked
                        {
                            self.confirmation = Some(Action::AgentSignOut(agent.target()));
                        }
                    });
                });
            }
        }
        self.draw_login(ui);
        if let Some(notifications) = &self.notifications {
            notifications.draw(ui, &mut self.action);
        }
        if let Some(network) = &self.network {
            ui.label("Network", Label::TITLE);
            let toggle = Toggle::DEFAULT.disabled(!network.can_manage);
            if ui
                .toggle("tailscale", "Tailscale sharing", network.sharing, &toggle)
                .changed
            {
                self.action = Some(Action::Sharing(!network.sharing));
            }
            if let Some(public) = &network.public {
                public.draw(
                    ui,
                    network.can_manage,
                    &mut self.public_address,
                    &mut self.action,
                );
            }
        }
        let can_manage = self.network.as_ref().is_some_and(|network| network.can_manage);
        self.defaults.draw(ui, can_manage, &mut self.action);
    }
}

impl Notifications {
    fn draw(&self, ui: &mut Ui, action: &mut Option<Action>) {
        use app_core::notify::Kind;

        ui.label("Notifications", Label::TITLE);
        let label = match self.kind {
            NotificationKind::Local => "Local notifications",
            NotificationKind::Push => "Push notifications",
        };
        if ui.toggle("notify", label, self.enabled, &Toggle::DEFAULT.disabled(self.changing)).changed {
            *action = Some(Action::Notifications(!self.enabled));
        }
        ui.label(self.status, Label::CAPTION);
        if self.enabled {
            if let Some([needs, finished]) = self.local_preferences {
                for (id, label, kind, on) in [
                    ("notify-needs", "Needs you", Kind::NeedsYou, needs),
                    ("notify-finished", "Turn finishes", Kind::Finished, finished),
                ] {
                    if ui.toggle(id, label, on, &Toggle::DEFAULT).changed {
                        *action = Some(Action::LocalNotification(kind, !on));
                    }
                }
            }
        }
        if self.can_test && ui.button("notify-test", "Send a test notification",
            &Button::DEFAULT.disabled(self.test == NotificationTest::Pending)).clicked
        {
            *action = Some(Action::TestNotification);
        }
        match self.test {
            NotificationTest::Idle => {}
            NotificationTest::Pending => { ui.label("Sending test notification", Label::CAPTION); }
            NotificationTest::Sent => { ui.label("Test notification sent", Label::CAPTION); }
        }
    }
}

impl Agent {
    fn target(&self) -> AgentTarget {
        AgentTarget {
            harness: self.harness.clone(),
            node: self.node.clone(),
        }
    }
}

impl Login {
    fn draw(&self, ui: &mut Ui, pasted: &mut String, action: &mut Option<Action>) {
        match self.state {
            LoginState::Done => {
                ui.label("Signed in", Label::BODY);
            }
            LoginState::Failed => {
                ui.label("Sign-in failed. Start a new attempt.", Label::BODY);
            }
            LoginState::Expired => {
                ui.label("Sign-in expired. Start a new attempt.", Label::BODY);
            }
            LoginState::Waiting => {
                ui.label("Waiting for sign-in", Label::BODY);
                if let Some(expires) = &self.expires {
                    ui.label_fmt(format_args!("Expires at {expires} UTC"), Label::CAPTION);
                }
                if !self.url.is_empty()
                    && ui
                        .button("open-login", "Open sign-in page", &Button::DEFAULT)
                        .clicked
                {
                    *action = Some(Action::OpenLogin(self.url.clone()));
                }
                if !self.code.is_empty() {
                    ui.row(Node::row().gap(12.0), |ui| {
                        ui.label(&self.code, Label::MONO);
                        if ui
                            .button("copy-code", "Copy code", &Button::DEFAULT)
                            .clicked
                        {
                            let _ = ui.request_clipboard_write(&self.code);
                        }
                    });
                }
                let name = match self.input {
                    LoginInput::None => "",
                    LoginInput::Code => "Paste the code after approving",
                    LoginInput::Address => "Paste the address after approving",
                };
                if !name.is_empty() {
                    ui.label(name, Label::BODY);
                    let field = TextField::SEARCH.name(name).secure(true);
                    if let Some(value) = ui.text_field("paste-login", pasted, &field).changed {
                        pasted.clear();
                        pasted.push_str(value);
                    }
                    let value = pasted.trim();
                    if ui
                        .button(
                            "submit-login",
                            "Continue",
                            &Button::DEFAULT.disabled(value.is_empty()),
                        )
                        .clicked
                    {
                        *action = Some(Action::Paste(
                            self.target.clone(),
                            self.id.clone(),
                            value.to_owned(),
                        ));
                        pasted.clear();
                    }
                }
                if ui
                    .button("cancel-login", "Cancel sign-in", &Button::DEFAULT)
                    .clicked
                {
                    *action = Some(Action::Cancel(self.target.clone(), self.id.clone()));
                    pasted.clear();
                }
            }
        }
    }
}

impl Public {
    fn draw(
        &self,
        ui: &mut Ui,
        can_manage: bool,
        address: &mut String,
        action: &mut Option<Action>,
    ) {
        if self.enabled {
            if ui
                .toggle(
                    "public",
                    "Public access",
                    true,
                    &Toggle::DEFAULT.disabled(!can_manage || self.pinned),
                )
                .changed
            {
                *action = Some(Action::DisablePublic);
            }
            if let Some(origin) = &self.origin {
                ui.label(origin, Label::CAPTION);
            }
            return;
        }
        ui.label("Public access", Label::BODY);
        if self.pinned || !can_manage {
            ui.label("Public access is off", Label::CAPTION);
            return;
        }
        if self.catch_all && self.candidate.is_none() {
            let field = TextField::SEARCH.name("Public address");
            if let Some(value) = ui.text_field("public-address", address, &field).changed {
                address.clear();
                address.push_str(value);
            }
        }
        let candidate = self.candidate.as_deref().unwrap_or(address.trim());
        if let Some((_, origin)) = self
            .verified
            .as_ref()
            .filter(|(requested, _)| requested.as_ref() == candidate)
        {
            ui.label("Address passed the public access checks", Label::CAPTION);
            ui.label(origin, Label::CAPTION);
            if ui
                .button("enable-public", "Enable access", &Button::DEFAULT)
                .clicked
            {
                *action = Some(Action::EnablePublic(origin.clone()));
            }
        } else if !candidate.is_empty() {
            if ui
                .button("check-public", "Check address", &Button::DEFAULT)
                .clicked
            {
                *action = Some(Action::CheckPublic(candidate.into()));
            }
        } else {
            ui.label(
                "Only this machine and your tailnet can reach the gateway",
                Label::CAPTION,
            );
        }
    }
}
