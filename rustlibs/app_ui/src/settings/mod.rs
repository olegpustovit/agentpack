use app_core::client::{Error, ErrorKind};
use app_core::preferences::ThemePreference;
use app_core::readers::agents::{SharedSignIn, SharedSignInState};
use app_core::readers::settings::DefaultSetting;
use app_core::readers::system_panes::{GitHubIdentityDraft, GitHubProfile};
use pxui::ui::{Node, Size};
use pxui::{Appearance, Button, Label, Segment, Segmented, TextField, Toggle, Ui};

mod defaults;
mod omp;
mod panes;
mod public_access;
mod vault;
pub use vault::ConnectState;
pub use public_access::PublicAction;
use app_core::readers::{settings::PublicAccess, system_actions::PublicReport};
pub use panes::{
    Connection, ConnectionKind, Fact, GitHub, GitIdentity, MemoryChange, MemoryState, OmpChange,
    OmpSetting, Pane, PaneAction, Panes,
};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::{panes_fixture, settings_fixture, shared_agents_fixture};

#[derive(Default)]
pub struct Settings {
    pub account: Option<Box<str>>,
    pub theme: ThemePreference,
    theme_change: Option<ThemePreference>,
    pub agents: Option<Vec<Agent>>,
    pub shared_agents: Option<Result<Vec<(Box<str>, SharedSignIn)>, Error>>,
    pub notifications: Option<Notifications>,
    pub network: Option<Network>,
    pub network_needs_update: bool,
    pub login: Option<Login>,
    github_create: Option<GitHubCreate>,
    pub defaults: defaults::Defaults,
    login_check: Option<Error>,
    chat_login: Option<(Box<str>, AgentTarget)>,
    pub panes: Panes,
    pasted: String,
    public_form: public_access::PublicForm,
    action: Option<Action>,
    confirmation: Option<Action>,
}

#[derive(Default)]
pub(crate) struct SectionHeadings {
    pub notifications: Option<pxui::Handle>,
    pub sharing: Option<pxui::Handle>,
    pub agents: Option<pxui::Handle>,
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
    pub github_identity: Option<GitHubLoginPurpose>,
    pub github_account: Option<GitHubProfile>,
    pub target: AgentTarget,
    pub id: Box<str>,
    pub state: LoginState,
    pub url: Box<str>,
    pub code: Box<str>,
    pub input: LoginInput,
    pub expires: Option<Box<str>>,
}

#[derive(Clone)]
pub enum GitHubLoginPurpose {
    Create,
    Existing(Box<str>),
}

struct GitHubCreate {
    name: String,
    label: String,
    email: usize,
    create_key: bool,
    upload: bool,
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
    pub system_preferences: [bool; 2],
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
    pub allowed_peers: Vec<Box<str>>,
    pub public: Option<PublicAccess>,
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
    NotificationEvent(app_core::notify::Kind, bool),
    SystemNotificationEvent(app_core::notify::SystemKind, bool),
    TestNotification,
    Sharing(bool),
    Public(PublicAction),
    Pane(PaneAction),
}

impl Settings {
    pub fn begin_public(&mut self, action: PublicAction) {
        self.public_form.begin(action);
    }

    pub fn finish_public(&mut self, action: PublicAction, result: Result<PublicReport, Error>) {
        if let Some(public) = self.public_form.finish(action, result) {
            if let Some(network) = &mut self.network {
                network.public = Some(public);
            }
        }
    }

    pub fn take_theme_change(&mut self) -> Option<ThemePreference> {
        self.theme_change.take()
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    pub(crate) fn confirmation(&self) -> Option<(&'static str, &'static str)> {
        match self.confirmation.as_ref()? {
            Action::SignOutEverywhere => Some(("Sign out everywhere?", "This signs your account out on every device.")),
            Action::AgentSignOut(_) => Some(("Sign this agent out?", "New chats stop using this sign-in on its machine. Running chats keep their session until they stop.")),
            Action::Pane(PaneAction::DeleteGit(_)) => Some(("Delete this Git identity?", "Its project bindings are removed. Chats started with the identity keep it until they restart.")),
            Action::Pane(PaneAction::DisconnectGitHub(_)) => Some(("Disconnect GitHub?", "New chats stop receiving this sign-in after the change syncs. Running chats keep it until they restart.")),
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

    pub(crate) fn start_login(&mut self, target: AgentTarget, method: Box<str>) {
        self.chat_login = None;
        self.action = Some(Action::Start(target, method));
    }

    pub(crate) fn cancel_login(&mut self) {
        if let Some(login) = self.login.take() { self.action = Some(Action::Cancel(login.target, login.id)); }
    }

    pub(crate) fn draw_login(&mut self, ui: &mut Ui) {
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

    pub(crate) fn draw_git_login(&mut self, ui: &mut Ui) {
        if let Some((login, identity)) = self.login.as_ref().and_then(|login| login.github_identity.as_ref().map(|id| (login, id))) {
            if let Some(account) = login.github_account.as_ref().filter(|_| login.state == LoginState::Done) {
                ui.label_fmt(format_args!("Signed in to GitHub as @{}", account.login), Label::BODY);
                if let GitHubLoginPurpose::Existing(identity) = identity {
                    if ui.button("attach-github", "Use this GitHub sign-in", &Button::DEFAULT).clicked {
                        self.action = Some(Action::Pane(PaneAction::GitHubAttach { identity: identity.clone(), login: login.id.clone() }));
                    }
                } else if let Some(form) = &mut self.github_create {
                    self.action = form.draw(ui, account, &login.id).map(Action::Pane).or(self.action.take());
                }
            }
            self.draw_login(ui);
        }
    }

    pub(crate) fn draw_shared_agents(&mut self, ui: &mut Ui) {
        if let Some(rows) = self.shared_agents.as_ref() {
            ui.label("Agent sign-ins", Label::TITLE);
            let rows = match rows {
                Ok(rows) => rows,
                Err(error) => {
                    let message = match error.kind {
                        ErrorKind::Status(403) => "Only the gateway owner can see shared sign-ins",
                        ErrorKind::NeedsUpdate => "Needs update",
                        _ => "Couldn't load shared sign-ins",
                    };
                    ui.label(message, Label::CAPTION);
                    if !matches!(error.kind, ErrorKind::Status(403) | ErrorKind::NeedsUpdate)
                        && ui.button("retry-shared-agents", "Retry", &Button::DEFAULT).clicked
                    {
                        self.action = Some(Action::CheckAgents);
                    }
                    return;
                }
            };
            for (name, row) in rows {
                ui.id(pxui::ui::key_of(0, &row.harness), |ui| {
                    ui.label(name, Label::BODY);
                    ui.label(match row.state {
                        SharedSignInState::Shared => "Shared with enrolled machines",
                        SharedSignInState::Expired => "Sign-in expired",
                        SharedSignInState::Stopped | SharedSignInState::None => "Not signed in",
                    }, Label::CAPTION);
                    if let Some(publisher) = &row.publisher_node {
                        ui.label_fmt(format_args!("Shared by {publisher}"), Label::CAPTION);
                    }
                    if matches!(row.state, SharedSignInState::Shared | SharedSignInState::Expired) {
                        if let Some(expires) = &row.expires_at {
                            ui.label_fmt(format_args!("Expiry {expires}"), Label::CAPTION);
                        }
                    }
                    if let Some(agent) = self.agents.as_ref().and_then(|agents| agents.iter().find(|agent| agent.harness == row.harness)) {
                        for (method, label) in &agent.methods {
                            if ui.button(pxui::ui::key_of(0, method), label, &Button::DEFAULT).clicked {
                                self.chat_login = None;
                                self.action = Some(Action::Start(agent.target(), method.clone()));
                            }
                        }
                        if row.state == SharedSignInState::Shared && agent.sign_out
                            && ui.button("shared-sign-out", "Sign out", &Button::DEFAULT).clicked
                        {
                            self.confirmation = Some(Action::AgentSignOut(agent.target()));
                        }
                    }
                });
            }
            if self.login.as_ref().is_some_and(|login| login.github_identity.is_none()) {
                self.draw_login(ui);
            }
        }
    }

    pub fn set_login(&mut self, login: Option<Login>) {
        if self.login.as_ref().map(|login| &login.id) != login.as_ref().map(|login| &login.id)
            || login
                .as_ref()
                .is_some_and(|login| login.state != LoginState::Waiting)
        {
            self.pasted.clear();
            self.github_create = login.as_ref().filter(|login| matches!(login.github_identity, Some(GitHubLoginPurpose::Create)))
                .and_then(|login| login.github_account.as_ref()).map(GitHubCreate::new);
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
                PaneAction::DeleteGit(_)
                    | PaneAction::DisconnectGitHub(_)
                    | PaneAction::RemoveConnection(_)
            ) {
                self.confirmation = Some(Action::Pane(action));
            } else {
                self.action = Some(Action::Pane(action));
            }
        }
    }

    fn draw_appearance(&mut self, ui: &mut Ui) {
        const VALUES: [ThemePreference; 3] = [ThemePreference::System, ThemePreference::Light, ThemePreference::Dark];
        const LABELS: [Segment; 3] = [Segment::new("System"), Segment::new("Light"), Segment::new("Dark")];
        let selected = VALUES.iter().position(|choice| *choice == self.theme);
        let chosen = ui.segmented("appearance", &LABELS, selected, &Segmented::DEFAULT.name("Appearance")).chosen;
        if let Some(chosen) = chosen.filter(|chosen| Some(*chosen) != selected) {
            self.theme_change = Some(VALUES[chosen]);
        }
        if self.theme == ThemePreference::System && ui.system_appearance() == Appearance::Unknown {
            ui.label("System appearance unavailable. Using Light.", Label::CAPTION);
        }
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui) -> SectionHeadings {
        let mut headings = SectionHeadings::default();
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
        ui.label("Appearance", Label::TITLE);
        self.draw_appearance(ui);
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
        } else if self.network.as_ref().is_some_and(|network| network.can_manage) {
            ui.label("Agent sign-ins", Label::TITLE);
            ui.label("Needs update", Label::BODY);
        }
        if self.login.as_ref().is_some_and(|login| login.github_identity.is_none()) {
            self.draw_login(ui);
        }
        if let Some(notifications) = &self.notifications {
            headings.notifications = Some(notifications.draw(ui, &mut self.action));
        }
        if let Some(network) = &self.network {
            headings.sharing = Some(ui.label("Network", Label::TITLE));
            let toggle = Toggle::DEFAULT.disabled(!network.can_manage);
            if ui
                .toggle("tailscale", "Tailscale sharing", network.sharing, &toggle)
                .changed
            {
                self.action = Some(Action::Sharing(!network.sharing));
            }
            if network.sharing {
                if network.allowed_peers.is_empty() {
                    ui.label("No additional machines or tags", Label::CAPTION);
                }
                for peer in &network.allowed_peers {
                    ui.label(peer, Label::CAPTION);
                }
            }
            if let Some(public) = &network.public {
                self.public_form.draw(ui, public, network.can_manage, &mut self.action);
            } else if network.can_manage {
                ui.label("Public access", Label::BODY);
                ui.label("Needs update", Label::CAPTION);
            }
        } else if self.network_needs_update {
            headings.sharing = Some(ui.label("Network", Label::TITLE));
            ui.label("Needs update", Label::BODY);
        }
        let can_manage = self.network.as_ref().is_some_and(|network| network.can_manage);
        headings.agents = self.defaults.draw(ui, can_manage, &mut self.action);
        headings
    }
}

impl GitHubCreate {
    fn new(profile: &GitHubProfile) -> Self {
        Self {
            name: if profile.name.is_empty() { profile.login.to_string() } else { profile.name.to_string() },
            label: format!("@{}", profile.login), email: 0, create_key: true, upload: false,
        }
    }

    fn draw(&mut self, ui: &mut Ui, account: &GitHubProfile, login: &str) -> Option<PaneAction> {
        for (id, name, value) in [("github-identity-label", "Name in Vault", &mut self.label), ("github-identity-author", "Author name", &mut self.name)] {
            ui.label(name, Label::BODY);
            if let Some(text) = ui.text_field(id, value, &TextField::DEFAULT.name(name)).changed {
                value.clear();
                value.push_str(text);
            }
        }
        ui.label("Commit email", Label::BODY);
        let addresses = std::iter::once(account.noreply.as_ref()).chain(account.verified_emails.iter().map(AsRef::as_ref))
            .filter(|address| !address.is_empty());
        let mut email = None;
        for (index, address) in addresses.enumerate() {
            if ui.button(index as u64, address, &Button::DEFAULT.selected(index == self.email)).clicked { self.email = index; }
            if index == self.email { email = Some(address); }
        }
        if email.is_none() { ui.label("Add a verified email on GitHub", Label::CAPTION); }
        if ui.toggle("github-create-key", "Create a signing key", self.create_key, &Toggle::DEFAULT).changed { self.create_key = !self.create_key; }
        if self.create_key && ui.toggle("github-upload-key", "Add the public key to GitHub", self.upload, &Toggle::DEFAULT).changed { self.upload = !self.upload; }
        if !ui.button("github-create-identity", "Create identity", &Button::DEFAULT.disabled(email.is_none() || self.name.trim().is_empty())).clicked { return None; }
        Some(PaneAction::GitHubCreate(GitHubIdentityDraft {
            login: login.into(), name: self.name.trim().into(), email: email?.into(), label: self.label.trim().into(),
            create_key: self.create_key, upload: self.upload,
        }))
    }
}

#[test]
fn settings_creates_a_github_identity_from_the_confirmed_profile() {
    use pxui::{Event, FrameIn, Role, testing};
    let profile = GitHubProfile {
        login: "fixture".into(), name: "Fixture Author".into(),
        noreply: "fixture@users.noreply.github.com".into(),
        verified_emails: vec!["author@example.invalid".into()],
    };
    let mut form = GitHubCreate::new(&profile);
    let mut action = None;
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut draw = |ui: &mut Ui| {
        if let Some(result) = form.draw(ui, &profile, "approved-login") { action = Some(result); }
    };
    ui.frame(&FrameIn::new(700.0, 700.0), &mut draw).unwrap();
    let at = testing::find(&ui, Role::Button, "Create identity").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let events = [Event::pointer(kind, 0, f64::from(at.x + at.w / 2.0), f64::from(at.y + at.h / 2.0))];
        ui.frame(&FrameIn::new(700.0, 700.0).events(&events), &mut draw).unwrap();
    }
    let Some(PaneAction::GitHubCreate(draft)) = action else { panic!("expected a confirmed GitHub identity") };
    assert_eq!(draft.login.as_ref(), "approved-login");
    assert_eq!(draft.name.as_ref(), "Fixture Author");
    assert_eq!(draft.email, profile.noreply);
    assert!(draft.create_key && !draft.upload);
}

impl Notifications {
    fn draw(&self, ui: &mut Ui, action: &mut Option<Action>) -> pxui::Handle {
        use app_core::notify::{Kind, SystemKind};

        let heading = ui.label("Notifications", Label::TITLE);
        let label = match self.kind {
            NotificationKind::Local => "Local notifications",
            NotificationKind::Push => {
                ui.label("Get notified when a chat needs you or finishes, even when the app is closed.", Label::CAPTION.wrap().grow());
                "Push notifications"
            }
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
                    if ui.toggle(id, label, on, &Toggle::DEFAULT.disabled(self.changing)).changed {
                        *action = Some(Action::NotificationEvent(kind, !on));
                    }
                }
            }
            for (id, label, kind) in [
                ("notify-limit", "A limit drops below 20%", SystemKind::Limit),
                ("notify-offline", "A machine goes offline", SystemKind::Offline),
            ] {
                let on = self.system_preferences[kind as usize];
                if ui.toggle(id, label, on, &Toggle::DEFAULT.disabled(self.changing)).changed {
                    *action = Some(Action::SystemNotificationEvent(kind, !on));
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
        heading
    }
}

#[test]
fn settings_explains_push_before_the_enable_control() {
    use pxui::{doc, testing, Role};
    let notifications = Notifications {
        kind: NotificationKind::Push, enabled: false, changing: false, can_test: false,
        status: "Off on this device", local_preferences: None,
        system_preferences: [true, false], test: NotificationTest::Idle,
    };
    let ui = doc::frames(2, &mut |ui| { notifications.draw(ui, &mut None); });
    let explanation = testing::find(&ui, Role::Label, "Get notified when a chat needs you or finishes, even when the app is closed.").unwrap();
    let toggle = testing::find(&ui, Role::Toggle, "Push notifications").unwrap();
    assert!(explanation.y + explanation.h <= toggle.y);
}

#[test]
fn settings_push_filters_send_the_selected_event_without_changing_the_other() {
    use pxui::{Event, FrameIn, Role, testing};
    let notifications = Notifications {
        kind: NotificationKind::Push, enabled: true, changing: false, can_test: true,
        status: "Push notifications are active", local_preferences: Some([true, false]),
        system_preferences: [true, false],
        test: NotificationTest::Idle,
    };
    let mut action = None;
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut draw = |ui: &mut Ui| {
        notifications.draw(ui, &mut action);
    };
    ui.frame(&FrameIn::new(393.0, 500.0), &mut draw).unwrap();
    let at = testing::find(&ui, Role::Toggle, "Needs you").unwrap();
    assert!(testing::find(&ui, Role::Toggle, "Turn finishes").is_some());
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let events = [Event::pointer(kind, 0, f64::from(at.x + at.w - 24.0), f64::from(at.y + at.h / 2.0))];
        ui.frame(&FrameIn::new(393.0, 500.0).events(&events), &mut draw).unwrap();
    }
    assert!(matches!(action, Some(Action::NotificationEvent(app_core::notify::Kind::NeedsYou, false))));
    assert_eq!(notifications.local_preferences, Some([true, false]));
    assert!(testing::find(&ui, Role::Toggle, "A limit drops below 20%").is_some());
    let offline = testing::find(&ui, Role::Toggle, "A machine goes offline").unwrap();
    let mut draw = |ui: &mut Ui| {
        notifications.draw(ui, &mut action);
    };
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let events = [Event::pointer(kind, 0, f64::from(offline.x + offline.w - 24.0), f64::from(offline.y + offline.h / 2.0))];
        ui.frame(&FrameIn::new(393.0, 500.0).events(&events), &mut draw).unwrap();
    }
    assert!(matches!(action, Some(Action::SystemNotificationEvent(app_core::notify::SystemKind::Offline, true))));
    assert_eq!(notifications.local_preferences, Some([true, false]));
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
