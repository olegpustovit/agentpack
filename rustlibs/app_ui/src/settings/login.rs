//! Signing an agent or a GitHub identity in: the web's `features/agents/sign-in.tsx`, in a sheet or under a chat.
use super::*;
use pxui::ui::{Align, Justify, Size};
use pxui::Role;

pub struct Agent {
    pub harness: Box<str>,
    pub name: Box<str>,
    /// Another machine it runs on, when this one lacks it.
    pub node: Option<Box<str>>,
    pub machine: Box<str>,
    pub methods: Vec<(Box<str>, Box<str>)>,
    pub sign_out: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentTarget {
    pub harness: Box<str>,
    pub node: Option<Box<str>>,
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
    /// When it ends, on the person's clock.
    pub expires: Option<Box<str>>,
}

#[derive(Clone)]
pub enum GitHubLoginPurpose {
    Create,
    Existing(Box<str>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    Waiting,
    Done,
    Failed,
    Expired,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LoginInput {
    None,
    Code,
    Address,
}

impl Agent {
    pub(super) fn target(&self) -> AgentTarget { AgentTarget { harness: self.harness.clone(), node: self.node.clone() } }
}

impl Settings {
    pub fn set_chat_login(&mut self, session: &str, target: &AgentTarget) {
        self.set_login(None);
        self.chat_login = Some((session.into(), target.clone()));
    }

    pub(crate) fn draw_chat_login(&mut self, ui: &mut Ui, node: &str, session: &str) {
        let here = self.chat_login.as_ref().is_some_and(|(id, target)| {
            id.as_ref() == session && target.node.as_deref() == Some(node) && self.login.as_ref().is_some_and(|login| login.target == *target)
        });
        if here { ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| { self.draw_login(ui); }); }
    }

    pub(crate) fn start_login(&mut self, target: AgentTarget, method: Box<str>) {
        self.chat_login = None;
        self.action = Some(Action::Start(target, method));
    }

    pub(crate) fn cancel_login(&mut self) {
        if let Some(login) = self.login.take() { self.action = Some(Action::Cancel(login.target, login.id)); }
    }

    pub fn set_login(&mut self, login: Option<Login>) {
        if self.login.as_ref().map(|login| &login.id) != login.as_ref().map(|login| &login.id) || login.as_ref().is_some_and(|login| login.state != LoginState::Waiting) {
            self.pasted.clear();
        }
        self.login_check = None;
        self.login = login;
        let Some(login) = &self.login else { return };
        (self.open.busy, self.open.error) = (false, None);
        match (&mut self.open.sheet, &login.github_identity) {
            (Some(Sheet::Identity(form)), Some(GitHubLoginPurpose::Create)) => {
                if let Some(profile) = &login.github_account { form.confirm(profile); }
            }
            (Some(Sheet::Permissions(_)), Some(GitHubLoginPurpose::Existing(identity))) if login.state == LoginState::Done => {
                self.open.busy = true;
                self.action = Some(Action::Pane(PaneAction::GitHubAttach { identity: identity.clone(), login: login.id.clone() }));
            }
            _ => {}
        }
    }

    pub fn login_check_failed(&mut self, error: Error) {
        if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404 | 410)) {
            if let Some(mut login) = self.login.take() {
                login.state = LoginState::Expired;
                (login.code, login.url, login.expires) = (Box::default(), Box::default(), None);
                self.set_login(Some(login));
            }
        } else {
            self.login_check = Some(error);
        }
    }

    /// Ends the sign-in a closed sheet leaves behind.
    pub(super) fn drop_login(&mut self) {
        if let Some(login) = self.login.take_if(|_| self.chat_login.is_none()).filter(|login| login.state == LoginState::Waiting) {
            self.action = Some(Action::Cancel(login.target, login.id));
        }
        self.pasted.clear();
    }

    pub fn found_agent(&mut self, harness: &str, found: Result<Option<Agent>, Error>) {
        match found {
            Ok(Some(agent)) => self.agents.get_or_insert_default().push(agent),
            Ok(None) => self.missing_agent = Some(harness.into()),
            Err(error) => (self.open.busy, self.open.error) = (false, Some(error)),
        }
    }

    pub(super) fn start_sign_in(&mut self, harness: Box<str>) {
        self.chat_login = None;
        self.missing_agent = None;
        self.login = None;
        if self.agents.as_ref().is_none_or(|agents| agents.iter().all(|agent| agent.harness != harness)) { self.action = Some(Action::FindAgent(harness.clone())); }
        self.open.sheet(Sheet::SignIn(harness));
    }

    // The sheet's own steps. Whether it closes.
    pub(super) fn sign_in_sheet(&mut self, ui: &mut Ui, harness: &str) -> bool {
        let name = vault::harness_name(harness);
        ledger::sheet_head(ui, &format!("Sign in to {name}"), &format!("{name} sign-ins are shared with every enrolled machine. Sign-in links expire if not completed in time."));
        if self.login.is_some() { return self.draw_login(ui); }
        let agent = self.agents.as_ref().and_then(|agents| agents.iter().find(|agent| agent.harness.as_ref() == harness));
        let mut start = None;
        match agent {
            Some(agent) if !agent.methods.is_empty() => {
                ui.row(Node::row().w(Size::Grow).gap(S[1]).wrap().justify(Justify::End), |ui| {
                    for (index, (id, label)) in agent.methods.iter().enumerate() {
                        let level = if index == 0 { Level::Primary } else { Level::Edge };
                        let text = if agent.methods.len() == 1 { format!("Sign in with {label}") } else { label.to_string() };
                        if ledger::pending(ui, self.open.busy, *ledger::SMALL_CTL, |ui| ledger::small(ui, index as i64, &text, level, false).clicked) { start = Some(Action::Start(agent.target(), id.clone())); }
                    }
                });
            }
            Some(agent) => ledger::note(ui, format_args!("Run {name} in a terminal on {} to sign in.", agent.machine)),
            None if self.missing_agent.as_deref() == Some(harness) => ledger::note(ui, format_args!("No online machine has {name} installed.")),
            None => {}
        }
        if let Some(error) = &self.open.error {
            ledger::refusal(ui, &format!("Couldn't sign {name} in."), error);
            if agent.is_none() && ledger::small(ui, "retry", "Retry", Level::Edge, false).clicked { start = Some(Action::FindAgent(harness.into())); }
        }
        if start.is_some() {
            (self.open.busy, self.open.error) = (true, None);
            self.action = start;
        }
        false
    }

    /// The steps of the running sign-in. Whether it was cancelled.
    pub(crate) fn draw_login(&mut self, ui: &mut Ui) -> bool {
        let Some(login) = &self.login else { return false };
        let github = login.github_identity.is_some();
        let name = if github { "GitHub" } else { vault::harness_name(&login.target.harness) };
        let machine = self.agents.as_ref().and_then(|agents| agents.iter().find(|agent| agent.target() == login.target)).map(|agent| agent.machine.as_ref())
            .or(login.target.node.as_deref()).or(self.machine.as_ref().map(|machine| machine.name.as_ref())).unwrap_or("this machine");
        let mut cancel = false;
        match login.state {
            LoginState::Done => ledger::note(ui, format_args!("✓ Signed in to {name} on {machine}")),
            LoginState::Failed | LoginState::Expired => {
                let text = if login.state == LoginState::Failed { "Sign-in failed." } else { "Sign-in failed. This attempt is no longer available." };
                ledger::problem(ui, text);
                ui.row(Node::row().w(Size::Grow).justify(Justify::End), |ui| cancel = ledger::small(ui, "retry-login", "Retry", Level::Edge, false).clicked);
                if cancel {
                    self.login = None;
                    ui.request_frame();
                }
                return false;
            }
            LoginState::Waiting => {
                let mut action = None;
                ui.column(Node::column().w(Size::Grow).gap(S[3]), |ui| {
                    step(ui, "1", |ui| {
                        ui.row(FIT, |ui| {
                            ui.label("Open the sign-in page", *BODY);
                            if let Some(host) = login.url.split('/').nth(2) { ui.label_fmt(format_args!(" · {host}"), BODY.color(TEXT2)); }
                        });
                        if !login.url.is_empty() && small_icon(ui, "open-login", "Open sign-in page", Level::Edge, 24.0, external).clicked { action = Some(Action::OpenLogin(login.url.clone())); }
                    });
                    if !login.code.is_empty() {
                        step(ui, "2", |ui| {
                            ui.label("Enter this code there", *BODY);
                            ui.row(FIT.gap(S[2]).align(Align::Center), |ui| {
                                ui.label(&login.code, BODY.size(22.0).weight(600).line_height(31.9).tracking(0.12));
                                let copied = self.open.just_copied(ui, "code");
                                if small_icon(ui, "copy-code", if copied { "Copied" } else { "Copy code" }, Level::Ghost, 24.0, if copied { check } else { copy }).clicked { self.open.copy(ui, "code", &login.code); }
                            });
                        });
                    }
                    if login.input != LoginInput::None {
                        step(ui, "2", |ui| {
                            let (hint, placeholder) = if login.input == LoginInput::Code { ("Paste the code the page shows after you approve.", "Code") }
                                else { ("Paste the address the page lands on after you approve. An error page there is fine.", "https://…") };
                            ui.label(hint, BODY.grow().wrap());
                            ui.row(Node::row().w(Size::Grow).gap(S[1]).align(Align::Center), |ui| {
                                let input = kit::field(ui, "paste-login", &self.pasted, &Field { name: hint, placeholder, secure: true, ..Field::default() });
                                if let Some(text) = input.changed { self.pasted = text; }
                                let ready = !self.pasted.trim().is_empty();
                                let sent = ledger::pending(ui, self.open.busy, *ledger::SMALL_CTL, |ui| ledger::small(ui, "submit-login", "Continue", Level::Primary, !ready).clicked)
                                    || input.focused && ready && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE);
                                if sent && !self.open.busy {
                                    (self.open.busy, self.open.error) = (true, None);
                                    action = Some(Action::Paste(login.target.clone(), login.id.clone(), self.pasted.trim().into()));
                                }
                            });
                            if let Some(error) = &self.open.error { ledger::refusal(ui, &format!("Couldn't sign {name} in."), error); }
                        });
                    }
                    if let Some(error) = &self.login_check { ledger::refusal(ui, &format!("Couldn't check the sign-in on {machine}."), error); }
                    ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center), |ui| {
                        ui.row(Node::row().w(Size::Grow), |ui| if let Some(expires) = &login.expires { ui.label_fmt(format_args!("Expires at {expires}"), *META); });
                        if self.login_check.is_some() && ledger::small(ui, "check-login", "Retry", Level::Edge, false).clicked { action = Some(Action::CheckLogin); }
                        cancel = ledger::small(ui, "cancel-login", "Cancel", Level::Edge, false).clicked;
                    });
                });
                if cancel {
                    action = Some(Action::Cancel(login.target.clone(), login.id.clone()));
                    self.login = None;
                    self.pasted.clear();
                }
                if action.is_some() { self.action = action; }
            }
        }
        cancel
    }
}

// A numbered step: its 20 px square, then the step.
fn step(ui: &mut Ui, number: &str, mut body: impl FnMut(&mut Ui)) {
    ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Start), |ui| {
        ui.row(Node::row().w_px(20.0).h_px(20.0).align(Align::Center).justify(Justify::Center).look(pxui::theme::Look::NONE.fill(ink(SURFACE))), |ui| { ui.label(number, META.role(Role::Unknown)); });
        ui.column(Node::column().w(Size::Grow).gap(S[1]).align(Align::Start), |ui| body(ui));
    });
}

type Draw = fn(&mut pxui::Paint, Rect);

// `ledger::small` with a Lucide mark before its word.
fn small_icon(ui: &mut Ui, key: &'static str, text: &str, level: Level, size: f32, draw: Draw) -> pxui::Response {
    ledger::small_with(ui, key, text, level, false, |ui| {
        let mark = ui.node("mark", Node::DEFAULT.w_px(size).h_px(size));
        ui.canvas(&mark, draw);
    })
}

fn lines(paint: &mut pxui::Paint, rect: Rect, runs: &[&[(f32, f32)]]) {
    let scale = rect.w / 24.0;
    for run in runs {
        for pair in run.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|(x, y)| (rect.x + x * scale, rect.y + y * scale));
            paint.line(a, b, pxui::Stroke::new(ink(TEXT)).width(2.0 * scale));
        }
    }
}
fn external(paint: &mut pxui::Paint, rect: Rect) { lines(paint, rect, &[&[(15.0, 3.0), (21.0, 3.0), (21.0, 9.0)], &[(10.0, 14.0), (21.0, 3.0)], &[(18.0, 13.0), (18.0, 20.0), (17.0, 21.0), (4.0, 21.0), (3.0, 20.0), (3.0, 7.0), (4.0, 6.0), (11.0, 6.0)]]); }
fn check(paint: &mut pxui::Paint, rect: Rect) { lines(paint, rect, &[&[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]]); }
fn copy(paint: &mut pxui::Paint, rect: Rect) { lines(paint, rect, &[&[(8.0, 9.0), (9.0, 8.0), (21.0, 8.0), (22.0, 9.0), (22.0, 21.0), (21.0, 22.0), (9.0, 22.0), (8.0, 21.0), (8.0, 9.0)], &[(4.0, 16.0), (2.0, 14.0), (2.0, 4.0), (4.0, 2.0), (14.0, 2.0), (16.0, 4.0)]]); }
