//! System > Settings: one page of groups, as the web's `features/settings/settings-view.tsx`. Menus, sheets and confirmations open over it.
use crate::kit::{self, *};
use crate::system::problems::Problems;
use crate::{Route, SystemQuery};
use app_core::client::{Error, ErrorKind};
use app_core::preferences::ThemePreference;
use app_core::readers::agents::SharedSignInState;
use app_core::readers::settings::DefaultSetting;
use app_core::readers::{settings::PublicAccess, system_actions::PublicReport, system_panes::GitHubProfile};
use ledger::{First, Ledger, Slot};
use pxui::geom::{Edges, Rect};
use pxui::ui::{Align, Node};
use pxui::{Handle, MenuItem, Ui};
use std::fmt;

mod defaults;
mod git;
mod globals;
pub(crate) mod ledger;
mod login;
mod omp;
mod panes;
mod public_access;
mod vault;
pub use git::{GitHub, GitIdentity};
pub use globals::Globals;
pub use login::{Agent, AgentTarget, GitHubLoginPurpose, Login, LoginInput, LoginState};
pub use omp::{OmpChange, OmpSetting};
pub use panes::{Connect, Fact, MemoryChange, MemoryState, Pane, PaneAction, Panes};
pub use public_access::PublicAction;
pub use vault::{ConnectState, Connection, ConnectionKind, Installed, SharedAgent};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::{panes_fixture, settings_fixture, shared_agents_fixture};

pub struct Settings {
    pub account: Option<Box<str>>,
    /// The machine this page's gateway runs on.
    pub machine: Option<Machine>,
    pub theme: ThemePreference,
    theme_change: Option<ThemePreference>,
    /// Whether terminals read their lines to a screen reader.
    pub terminal_reader: bool,
    pub agents: Option<Vec<Agent>>,
    pub shared_agents: Option<Result<Vec<SharedAgent>, Error>>,
    pub notifications: Option<Notifications>,
    pub network: Option<Network>,
    pub network_needs_update: bool,
    pub login: Option<Login>,
    pub defaults: defaults::Defaults,
    pub globals: Globals,
    login_check: Option<Error>,
    chat_login: Option<(Box<str>, AgentTarget)>,
    /// The agent no online machine has.
    missing_agent: Option<Box<str>>,
    vault_agent: Option<Agent>,
    pub panes: Panes,
    pasted: String,
    public_form: public_access::PublicForm,
    action: Option<Action>,
    open: Open,
    more_events: bool,
    show_omp: bool,
    linked: Option<Box<str>>,
    /// The linked group, what had arrived, and whether it has been scrolled to.
    revealed: Option<(Box<str>, u16, bool)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            account: None, machine: None, theme: ThemePreference::default(), theme_change: None, terminal_reader: true, agents: None, shared_agents: None,
            notifications: None, network: None, network_needs_update: false, login: None, defaults: Default::default(), globals: Default::default(), login_check: None, chat_login: None, missing_agent: None, vault_agent: None,
            panes: Panes::default(), pasted: String::new(), public_form: Default::default(), action: None, open: Open::default(),
            more_events: false, show_omp: false, linked: None, revealed: None,
        }
    }
}

pub struct Machine {
    pub name: Box<str>,
    pub version: Box<str>,
    pub platform: Box<str>,
    /// Oh My Pi is installed on it.
    pub omp: bool,
}

/// What is open over the page: one menu, one sheet, one question.
#[derive(Default)]
struct Open {
    menu: Option<(Menu, Rect)>,
    sheet: Option<Sheet>,
    /// The sheet's request is under way.
    busy: bool,
    /// Why the sheet's last request was refused.
    error: Option<Error>,
    /// The sheet has not been drawn in its place yet: its first field takes the keyboard.
    fresh: bool,
    ask: Option<Ask>,
    /// What was copied last, and when (frame-clock seconds).
    copied: Option<(Box<str>, f64)>,
}

impl Open {
    fn sheet(&mut self, sheet: Sheet) { (self.sheet, self.busy, self.error, self.fresh) = (Some(sheet), false, None, true); }

    fn copy(&mut self, ui: &mut Ui, id: &str, text: &str) {
        let _ = ui.request_clipboard_write(text);
        self.copied = Some((id.into(), ui.now()));
    }

    /// Whether `id` was copied within the last two seconds.
    fn just_copied(&self, ui: &mut Ui, id: &str) -> bool {
        let Some((_, at)) = self.copied.as_ref().filter(|(copied, _)| copied.as_ref() == id) else { return false };
        let left = at + 2.0 - ui.now();
        if left > 0.0 { ui.repaint_after(left); }
        left > 0.0
    }
}

enum Menu {
    Theme,
    Permissions,
    Add,
    Logins,
    Agent(Box<str>),
    Git(Box<str>),
    Connection(Box<str>),
    /// The choices of a sheet's or a setting's value.
    Choice(Box<str>),
}

enum Sheet {
    SignIn(Box<str>),
    Identity(git::IdentityForm),
    Permissions(git::PermissionsForm),
    Aliases { identity: Box<str>, text: String },
    Import(git::ImportForm),
    Connection(vault::ConnectionForm),
    Secret(vault::SecretForm),
    Rename { id: Box<str>, was: Box<str>, text: String },
    Value(omp::ValueForm),
    Model(omp::ModelPicker),
}

/// A question before an irreversible action.
struct Ask {
    title: String,
    body: String,
    action: &'static str,
    danger: bool,
    /// The switch of a deleted Git identity: also remove its key from GitHub.
    remove_key: Option<bool>,
    then: Action,
}

pub struct Notifications {
    pub kind: NotificationKind,
    pub enabled: bool,
    pub changing: bool,
    pub can_test: bool,
    pub status: &'static str,
    /// The system refuses notifications from this app.
    pub blocked: bool,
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

pub enum Action {
    SignOut,
    SignOutEverywhere,
    Start(AgentTarget, Box<str>),
    Paste(AgentTarget, Box<str>, String),
    Cancel(AgentTarget, Box<str>),
    AgentSignOut(AgentTarget),
    CheckAgents,
    CheckLogin,
    /// Look for a machine that has this agent.
    FindAgent(Box<str>),
    ReadDefaults,
    /// Read the whole page again.
    Read,
    ChangeDefault(DefaultSetting, bool),
    OpenLogin(Box<str>),
    TerminalReader(bool),
    Notifications(bool),
    NotificationEvent(app_core::notify::Kind, bool),
    SystemNotificationEvent(app_core::notify::SystemKind, bool),
    TestNotification,
    Sharing(bool),
    Public(PublicAction),
    Pane(PaneAction),
    Globals(app_core::readers::global_packages::Action),
}

const THEMES: [(ThemePreference, &str); 3] = [(ThemePreference::System, "Auto"), (ThemePreference::Light, "Light"), (ThemePreference::Dark, "Dark")];

impl Settings {
    pub fn begin_public(&mut self, action: PublicAction) { self.public_form.begin(action); }

    pub fn finish_public(&mut self, action: PublicAction, result: Result<PublicReport, Error>) {
        if let Some(public) = self.public_form.finish(action, result) {
            if let Some(network) = &mut self.network { network.public = Some(public); }
        }
    }

    pub fn take_theme_change(&mut self) -> Option<ThemePreference> { self.theme_change.take() }

    pub fn take_action(&mut self) -> Option<Action> { self.action.take().or_else(|| self.globals.take_request().map(Action::Globals)) }

    pub(crate) fn collect_pane_action(&mut self) {
        if let Some(action) = self.panes.take_action() { self.action = Some(Action::Pane(action)); }
    }

    /// The open sheet's request ended: a success closes it, a refusal keeps it with the reason. Whether a sheet was waiting.
    pub fn finish_sheet(&mut self, result: Result<(), Error>) -> bool {
        if !std::mem::take(&mut self.open.busy) { return false; }
        match result {
            Ok(()) => self.open.sheet = None,
            Err(error) => self.open.error = Some(error),
        }
        true
    }

    /// How a sign-in to an MCP server goes. An open sheet shows its own refusal.
    pub fn connection_state(&mut self, state: ConnectState) {
        let kept = match &state {
            ConnectState::Failed(refused) => self.finish_sheet(Err(refused.error.clone())),
            ConnectState::Waiting => { self.finish_sheet(Ok(())); false }
            _ => false,
        };
        if kept { self.panes.stop_connection_wait(); } else { self.panes.connection_state(state); }
    }

    fn reset_views(&mut self, anchor: Option<&str>) {
        if self.linked.as_deref() == anchor { return; }
        self.linked = anchor.map(Into::into);
        if anchor == Some("omp") {
            self.show_omp = true;
            self.panes.read_omp();
        }
    }

    /// The page's groups. Returns where they lead and the linked part.
    pub(crate) fn draw(&mut self, ui: &mut Ui, query: &SystemQuery, anchor: Option<&str>, problems: &mut Problems) -> (Option<Route>, Option<Handle>) {
        self.reset_views(anchor);
        let mut next = None;
        let mut target = None;
        let ledger = Ledger { wide: ui.box_of_key("ledger").map_or(!phone(), |b| ui.rect(&b).w >= 600.0) };
        // A phone's section words already name the page.
        if !phone() { kit::headline(ui, "Settings", false); }
        let column = ui.node("ledger", Node::column().w(pxui::ui::Size::Grow));
        ui.within(&column, &mut |ui| {
            self.draw_browser(ui, ledger);
            let mut omp = None;
            let chats = self.draw_defaults(ui, ledger, &mut omp);
            let packages = self.draw_globals(ui, ledger);
            let notifications = self.draw_notifications(ui, ledger);
            let vault = self.draw_vault(ui, ledger, query, &mut next);
            let network = self.draw_network(ui, ledger);
            let (trouble, picked) = problems.draw(ui, query, anchor == Some("problems"));
            if let Some(query) = picked { next = Some(Route::System { query, anchor: Some("problems".into()) }); }
            self.draw_account(ui, ledger);
            target = match anchor {
                Some("agents") => Some(chats),
                Some("packages") => Some(packages),
                Some("omp") => omp,
                Some("notifications") => Some(notifications),
                Some("vault" | "git-identities" | "connections") => Some(vault),
                Some("sharing") => Some(network),
                Some("problems") => Some(trouble),
                _ => None,
            };
        });
        (next, target)
    }

    /// After the page: shows the linked group and draws what is open over everything.
    pub(crate) fn draw_over(&mut self, ui: &mut Ui, page: &Handle, target: Option<Handle>, problems: &Problems) {
        self.reveal(ui, page, target, problems);
        self.draw_open(ui);
    }

    // Scrolls the linked group to the top, again while what is above it is still arriving.
    fn reveal(&mut self, ui: &mut Ui, page: &Handle, target: Option<Handle>, problems: &Problems) {
        let (Some(anchor), Some(target)) = (&self.linked, target) else { return self.revealed = None };
        let ready = [self.defaults.ready(), self.notifications.is_some(), self.shared_agents.is_some(), self.panes.git.is_some(), self.panes.connections.is_some(),
            self.network.is_some(), problems.ready(), self.machine.is_some(), self.globals.ready()];
        let state = ready.iter().enumerate().fold(0u16, |bits, (i, on)| bits | u16::from(*on) << i);
        // What arrived in this frame is only placed by the next.
        if self.revealed.as_ref().is_none_or(|(done, at, _)| done != anchor || *at != state) {
            self.revealed = Some((anchor.clone(), state, false));
            return ui.request_frame();
        }
        let Some((_, _, done @ false)) = &mut self.revealed else { return };
        *done = true;
        let (view, at) = (ui.rect(page), ui.rect(&target));
        let offset = ui.scroll(page).settled + at.y - view.y - if &**anchor == "omp" { 0.0 } else { S[1] };
        ui.set_scroll_offset(page, offset.max(0.0));
    }

    fn draw_browser(&mut self, ui: &mut Ui, ledger: Ledger) {
        ledger.group(ui, "This device", First::Word, |_| {}, |ui| {
            let current = THEMES.iter().find(|(theme, _)| *theme == self.theme).map_or("", |(_, name)| name);
            let unknown = self.theme == ThemePreference::System && ui.system_appearance() == pxui::Appearance::Unknown;
            ledger.lead(ui, "Theme", unknown.then_some(&"The system doesn't say. Using Light." as &dyn fmt::Display), false, First::Word, |ui| {
                if let Some(at) = ledger::value(ui, "theme", "Theme", current) { self.open.menu = Some((Menu::Theme, at)); }
            });
            ledger.lead(ui, "Screen reader terminal", None, false, First::Switch, |ui| {
                if ledger::toggle(ui, ledger, "terminal-reader", "Screen reader terminal", self.terminal_reader, true) {
                    self.terminal_reader = !self.terminal_reader;
                    self.action = Some(Action::TerminalReader(self.terminal_reader));
                }
            });
        });
    }

    fn draw_defaults(&mut self, ui: &mut Ui, ledger: Ledger, omp: &mut Option<Handle>) -> Handle {
        let mine = self.network.as_ref().is_none_or(|network| network.can_manage);
        ledger.group(ui, "New chats", if mine { First::Word } else { First::Text }, |_| {}, |ui| {
            if let Some(at) = self.defaults.draw(ui, ledger, mine, &mut self.action) { self.open.menu = Some((Menu::Permissions, at)); }
            if self.show_omp || self.machine.as_ref().is_some_and(|machine| machine.omp) {
                *omp = Some(ledger.plain(ui, "Oh My Pi", |ui| {
                    if kit::word(ui, "omp", if self.show_omp { "Hide" } else { "Models" }).clicked {
                        self.show_omp = !self.show_omp;
                        if self.show_omp { self.panes.read_omp(); }
                    }
                }));
                if self.show_omp { ledger.inset(ui, |ui| self.panes.draw_omp(ui, ledger, &mut self.open)); }
            }
        })
    }

    fn draw_globals(&mut self, ui: &mut Ui, ledger: Ledger) -> Handle {
        ledger.group(ui, "Global packages", First::Word, |_| {}, |ui| {
            let vault = self.panes.connections.as_ref().and_then(|rows| rows.as_ref().ok()).map(Vec::as_slice);
            self.globals.draw(ui, ledger, vault);
        })
    }

    fn draw_notifications(&mut self, ui: &mut Ui, ledger: Ledger) -> Handle {
        ledger.group(ui, "Notifications", First::Switch, |_| {}, |ui| {
            if let Some(notifications) = &self.notifications { notifications.draw(ui, ledger, &mut self.more_events, &mut self.action); }
        })
    }

    fn draw_network(&mut self, ui: &mut Ui, ledger: Ledger) -> Handle {
        let mine = self.network.as_ref().is_some_and(|network| network.can_manage);
        ledger.group(ui, "Network", if mine { First::Switch } else { First::Text }, |_| {}, |ui| {
            let Some(network) = &self.network else {
                if self.network_needs_update { ledger.row(ui, "sharing", "Update this gateway to change these.", None, Slot::None, ""); }
                return;
            };
            let peers = Joined(&network.allowed_peers, "No additional machines or tags");
            ledger.lead(ui, "Tailscale", network.sharing.then_some(&peers as &dyn fmt::Display), false, if mine { First::Switch } else { First::Text }, |ui| {
                if ledger::toggle(ui, ledger, "tailscale", "Tailscale sharing", network.sharing, mine) {
                    self.action = Some(Action::Sharing(!network.sharing));
                }
            });
            if let Some(public) = &network.public {
                self.public_form.draw(ui, ledger, public, network.can_manage, &mut self.open, &mut self.action);
            }
        })
    }

    fn draw_account(&mut self, ui: &mut Ui, ledger: Ledger) {
        ledger.group(ui, "Account", First::Word, |_| {}, |ui| {
            let email = self.account.as_deref().filter(|email| !email.is_empty()).unwrap_or("Signed in");
            let machine = self.machine.as_ref().map(|machine| machine as &dyn fmt::Display);
            if ledger.row(ui, "account", email, machine, Slot::Shown("Sign out"), "").word { self.action = Some(Action::SignOut); }
            if kit::word(ui, "sign-out-all", "Sign out everywhere…").clicked {
                let account = self.account.as_deref().unwrap_or("this account");
                self.open.ask = Some(Ask {
                    title: "Sign out everywhere?".into(),
                    body: format!("End every login for {account} on every browser, including connected assistants. Agents keep running."),
                    action: "Sign out everywhere", danger: true, remove_key: None, then: Action::SignOutEverywhere,
                });
            }
        });
    }

    // Menus, sheets and questions, over everything.
    fn draw_open(&mut self, ui: &mut Ui) {
        self.draw_sheet(ui);
        if let Some((kind, at)) = self.open.menu.take() {
            if self.draw_menu(ui, &kind, at) { self.open.menu = self.open.menu.take().or(Some((kind, at))); }
        }
        if let Some(ask) = &mut self.open.ask {
            let answer = match &mut ask.remove_key {
                Some(on) => kit::confirm_with(ui, "settings-ask", &ask.title, &ask.body, ask.action, true, |ui| {
                    let option = "Also remove the key from GitHub";
                    ui.row(Node::row().w(pxui::ui::Size::Grow).justify(if phone() { pxui::ui::Justify::Start } else { pxui::ui::Justify::Center }).gap(S[1]).align(Align::Center), |ui| {
                        if kit::switch(ui, "option", option, *on).clicked { *on = !*on; }
                        // The web balances its two lines on a phone.
                        ui.label(if phone() { "Also remove the key\nfrom GitHub" } else { option }, BODY.color(TEXT2));
                    });
                }),
                None => kit::confirm(ui, "settings-ask", &ask.title, &ask.body, ask.action, ask.danger),
            };
            if answer != Answer::Open {
                let ask = self.open.ask.take().expect("an open question");
                ui.request_frame();
                if answer == Answer::Confirmed {
                    self.action = Some(match (ask.then, ask.remove_key) {
                        (Action::Pane(PaneAction::DeleteGit { id, .. }), Some(remove_key)) => Action::Pane(PaneAction::DeleteGit { id, remove_key }),
                        (then, _) => then,
                    });
                }
            }
        }
    }

    fn draw_sheet(&mut self, ui: &mut Ui) {
        let Some(mut sheet) = self.open.sheet.take() else { return };
        let (name, width) = match &sheet {
            Sheet::SignIn(_) => ("Sign in", 520.0),
            Sheet::Identity(_) => ("Add git identity", 520.0),
            Sheet::Permissions(_) => ("GitHub permissions", 520.0),
            Sheet::Aliases { .. } => ("GitHub SSH aliases", 520.0),
            Sheet::Import(_) => ("Import from machines", 640.0),
            Sheet::Connection(_) => ("Add connection", 520.0),
            Sheet::Secret(_) => ("Secret", 520.0),
            Sheet::Rename { .. } => ("Rename", 520.0),
            Sheet::Value(_) => ("Oh My Pi setting", 480.0),
            Sheet::Model(_) => ("Oh My Pi model", 760.0),
        };
        let mut close = false;
        // A phone's sheet starts under the window, where a field cannot take the keyboard: ask again once it has a place.
        let placed = ui.box_of_key("settings-sheet").is_some();
        let open = kit::sheet(ui, "settings-sheet", name, width, |ui| {
            close |= match &mut sheet {
                Sheet::SignIn(harness) => self.sign_in_sheet(ui, harness),
                Sheet::Identity(form) => self.identity_sheet(ui, form),
                Sheet::Permissions(form) => self.permissions_sheet(ui, form),
                Sheet::Aliases { identity, text } => self.aliases_sheet(ui, identity, text),
                Sheet::Import(form) => self.import_sheet(ui, form),
                Sheet::Connection(form) => self.connection_sheet(ui, form),
                Sheet::Secret(form) => self.secret_sheet(ui, form),
                Sheet::Rename { id, was, text } => self.rename_sheet(ui, id, was, text),
                Sheet::Value(form) => self.value_sheet(ui, form),
                Sheet::Model(form) => self.model_sheet(ui, form),
            };
        });
        self.open.fresh &= !placed;
        if open && !close {
            self.open.sheet = Some(sheet);
            return;
        }
        // A menu's own press or Escape is not the sheet's.
        if matches!(self.open.menu, Some((Menu::Choice(_), _))) && !close {
            self.open.sheet = Some(sheet);
            return;
        }
        (self.open.busy, self.open.error) = (false, None);
        if matches!(sheet, Sheet::SignIn(_) | Sheet::Identity(_) | Sheet::Permissions(_)) && self.action.is_none() { self.drop_login(); }
        ui.request_frame();
    }

    // Draws the open menu and acts on its choice. Whether it stays open.
    fn draw_menu(&mut self, ui: &mut Ui, kind: &Menu, at: Rect) -> bool {
        let chosen = match kind {
            Menu::Theme => {
                let items = THEMES.map(|(theme, name)| MenuItem::new(name).selected(theme == self.theme));
                let result = kit::menu_grouped(ui, "theme-menu", at, true, "Theme", &items, S[1]);
                if let Some(index) = result.chosen { self.theme_change = Some(THEMES[index].0).filter(|theme| *theme != self.theme); }
                result
            }
            Menu::Permissions => {
                let never = self.defaults.never_asks();
                let items = [MenuItem::new("Ask first").selected(!never), MenuItem::new("Never ask").selected(never)];
                let result = kit::menu_grouped(ui, "permissions-menu", at, true, "Permissions", &items, S[1]);
                if let Some(index) = result.chosen.filter(|index| (*index == 1) != never) {
                    self.action = Some(Action::ChangeDefault(DefaultSetting::Permissions, index == 1));
                }
                result
            }
            Menu::Add | Menu::Logins | Menu::Agent(_) | Menu::Connection(_) => return self.vault_menu(ui, kind, at),
            Menu::Git(id) => return self.git_menu(ui, id, at),
            Menu::Choice(key) => return self.choice_menu(ui, key, at),
        };
        if chosen.chosen.is_some() || chosen.dismissed { ui.request_frame(); }
        chosen.chosen.is_none() && !chosen.dismissed
    }
}

impl fmt::Display for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "agentpack {} · {}", self.version, self.platform) }
}

/// Names joined by commas, or a sentence when there are none.
struct Joined<'a>(&'a [Box<str>], &'static str);

impl fmt::Display for Joined<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() { return f.write_str(self.1); }
        for (index, name) in self.0.iter().enumerate() {
            write!(f, "{}{name}", if index == 0 { "" } else { ", " })?;
        }
        Ok(())
    }
}

impl Notifications {
    fn draw(&self, ui: &mut Ui, ledger: Ledger, more: &mut bool, action: &mut Option<Action>) {
        use app_core::notify::{Kind, SystemKind};
        if self.blocked {
            ledger.row(ui, "blocked", "Notifications are blocked", Some(&self.status), Slot::None, "");
            return;
        }
        ledger.lead(ui, "Notify this device", (!self.status.is_empty()).then_some(&self.status as &dyn fmt::Display), false, First::Switch, |ui| {
            if ledger::toggle(ui, ledger, "notify", "Notify this device", self.enabled, true) && !self.changing { *action = Some(Action::Notifications(!self.enabled)); }
        });
        if !self.enabled { return; }
        let mut event = |ui: &mut Ui, key: &'static str, name: &str, on: bool, change: fn(bool) -> Action| {
            ledger.lead(ui, name, None, true, First::Switch, |ui| {
                if ledger::toggle(ui, ledger, key, name, on, true) && !self.changing { *action = Some(change(!on)); }
            });
        };
        if let Some([needs, finished]) = self.local_preferences {
            event(ui, "notify-needs", "Needs you", needs, |on| Action::NotificationEvent(Kind::NeedsYou, on));
            event(ui, "notify-finished", "Turn finishes", finished, |on| Action::NotificationEvent(Kind::Finished, on));
        }
        if *more {
            event(ui, "notify-limit", "A limit drops below 20%", self.system_preferences[SystemKind::Limit as usize], |on| Action::SystemNotificationEvent(SystemKind::Limit, on));
            event(ui, "notify-offline", "A machine goes offline", self.system_preferences[SystemKind::Offline as usize], |on| Action::SystemNotificationEvent(SystemKind::Offline, on));
        }
        ledger.inset(ui, |ui| { ui.row(FIT.gap(S[3]).padding(Edges::ZERO.l(if ledger.wide { 0.0 } else { S[4] })), |ui| {
            ui.row(FIT.min_w(*CTL).justify(pxui::ui::Justify::End), |ui| {
                if kit::word(ui, "notify-more", if *more { "Less" } else { "More" }).clicked { *more = !*more; }
            });
            if self.can_test {
                let text = match self.test { NotificationTest::Idle => "Send test", NotificationTest::Pending => "Sending test", NotificationTest::Sent => "Test sent" };
                if kit::word(ui, "notify-test", text).clicked && self.test != NotificationTest::Pending { *action = Some(Action::TestNotification); }
            }
        }); });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::testing::{click, find};
    use pxui::{FrameIn, Role};

    fn notifications(kind: NotificationKind) -> Notifications {
        Notifications { kind, enabled: true, changing: false, can_test: false, status: "", blocked: false, local_preferences: Some([true, false]), system_preferences: [true, false], test: NotificationTest::Idle }
    }

    #[test]
    fn settings_notification_switches_change_only_their_own_event() {
        let notifications = notifications(NotificationKind::Push);
        let (mut more, mut action) = (true, None);
        let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
        ui.set_a11y(true);
        let mut draw = |ui: &mut Ui| notifications.draw(ui, Ledger { wide: true }, &mut more, &mut action);
        ui.frame(&FrameIn::new(700.0, 500.0), &mut draw).unwrap();
        let at = find(&ui, Role::Toggle, "A machine goes offline").unwrap();
        click(&mut ui, f64::from(at.x + 10.0), f64::from(at.y + at.h / 2.0), &mut draw);
        assert!(matches!(action, Some(Action::SystemNotificationEvent(app_core::notify::SystemKind::Offline, true))));
        assert_eq!(notifications.local_preferences, Some([true, false]));
    }

    #[test]
    fn settings_sheet_keeps_a_refusal_and_closes_on_success() {
        let mut settings = Settings::default();
        assert!(!settings.finish_sheet(Ok(())));
        settings.open.sheet(Sheet::Aliases { identity: "id".into(), text: String::new() });
        settings.send(PaneAction::GitAliases("id".into(), Vec::new()));
        assert!(settings.finish_sheet(Err(ErrorKind::Status(400).into())));
        assert!(settings.open.sheet.is_some() && settings.open.error.is_some());
        settings.send(PaneAction::GitAliases("id".into(), Vec::new()));
        assert!(settings.finish_sheet(Ok(())));
        assert!(settings.open.sheet.is_none());
    }
}
