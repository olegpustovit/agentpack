#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
pub(crate) mod ledger;
mod machines;
mod machine_jobs;
pub mod problems;
mod usage;

#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::{machines_fixture, usage_fixture};

pub use machines::{Cli, Machine, MachineDetail, Machines};
pub use machine_jobs::{MachineAction, Maintenance, WorktreeRow, Worktrees};
pub use usage::{cli_rank, AgentLimit, Hour, LimitWindow, Period, UsageReport, Window};

use crate::kit::{self, Level, BODY, CTL, META, S, TEXT};
use crate::settings::{AgentTarget, LoginState, Pane, Settings};
use crate::{Route, SystemQuery};
use app_core::store::Store;
use pxui::geom::{Edges, Rect};
use pxui::ui::{Align, Justify, Node, Size};
use pxui::{Button, Fill, Pressable, Role, Ui};
use std::time::Instant;
use usage::{Range, Request, Usage};

#[derive(Clone, Copy, Eq, PartialEq)]
enum SettingsSection {
    Notifications,
    Sharing,
    Agents,
    Problems,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SettingsReveal {
    section: SettingsSection,
    sign_ins: Option<usize>,
    account: bool,
    notifications: bool,
    network: (bool, bool),
}

#[derive(Default)]
pub struct System {
    usage: Usage,
    pub machines: Machines,
    pub settings: Settings,
    pub problems: problems::Problems,
    pub memory_available: bool,
    revealed: Option<SettingsReveal>,
    sign_in: Option<SignIn>,
}

/// The dialog that signs a CLI in on a machine, before and during the sign-in.
#[derive(Clone)]
pub struct SignIn {
    target: AgentTarget,
    title: Box<str>,
    body: Box<str>,
    by_hand: Box<str>,
    /// Ways to sign in, as ID and button text; empty when the CLI signs in only in its own terminal.
    methods: Vec<(Box<str>, Box<str>)>,
}

impl SignIn {
    /// It runs on `machine`: `node`, unless that is this one. `chosen` says a person picked it.
    pub fn new(harness: &str, name: &str, machine: &str, node: Option<Box<str>>, chosen: bool, methods: &[(Box<str>, Box<str>)]) -> Self {
        let starts = if chosen { format!("Starts on {machine}. ") } else { String::new() };
        Self {
            target: AgentTarget { harness: harness.into(), node },
            title: format!("Sign in to {name}").into(),
            body: format!("{starts}{name} sign-ins are shared with every enrolled machine. Sign-in links expire if not completed in time.").into(),
            by_hand: format!("Run {name} in a terminal on {machine} to sign in.").into(),
            methods: match methods {
                [(id, label)] => vec![(id.clone(), format!("Sign in with {label}").into())],
                methods => methods.to_vec(),
            },
        }
    }
}

const SECTIONS: [(&str, &str); 4] = [("usage", "Usage"), ("machines", "Machines"), ("memory", "Memory"), ("settings", "Settings")];

/// Work under way: the progress line, its step and how long it has taken.
fn working(ui: &mut Ui, label: &str, since: Instant) {
    let row = ui.row(kit::FIT.gap(S[2]).align(Align::Center).role(Role::StatusBar), |ui| {
        kit::working_line(ui);
        ui.label(label, META.ellipsis());
        let seconds = since.elapsed().as_secs();
        ui.label_fmt(format_args!("{}:{:02}", seconds / 60, seconds % 60), META.role(Role::Unknown));
    });
    ui.a11y_name(&row, label);
    ui.repaint_after(1.0);
}

impl System {
    pub fn set_usage(&mut self, report: UsageReport) {
        self.usage.load(report);
    }

    pub(crate) fn reset_reveal(&mut self) {
        self.revealed = None;
    }

    /// The section a System route shows; any other anchor is a place inside Settings, and a machine's page belongs to Machines.
    fn section(&self, route: &Route) -> usize {
        match route {
            Route::System { anchor, .. } => match anchor.as_deref() {
                None | Some("usage") => 0,
                Some("machines") => 1,
                Some("memory") if self.memory_available => 2,
                _ => 3,
            },
            _ => 1,
        }
    }

    /// The sections: rows of the list column, or one line of words above the section on a phone.
    pub(crate) fn draw_nav(&self, ui: &mut Ui, route: &Route) -> Option<Route> {
        let (phone, selected) = (kit::phone(), self.section(route));
        let mut next = None;
        let node = if phone { Node::row().gap(S[5]) } else { Node::column() };
        let nav = ui.node("system-nav", node.w(Size::Grow).role(Role::TabList));
        ui.within(&nav, &mut |ui| {
            for (index, (id, name)) in SECTIONS.into_iter().enumerate().filter(|(index, _)| *index != 2 || self.memory_available) {
                let on = index == selected;
                let row = if phone { kit::FIT.min_h(*CTL).padding(Edges::ZERO.b(3.0)) } else { Node::row().w(Size::Grow).min_h(*kit::ROW_LIST).pad_x(S[4]) };
                let press = ui.pressable(id, row.align(Align::Center).role(Role::Tab), &Pressable::DEFAULT.look(&kit::WASH).selected(on), |ui, _| {
                    ui.label(name, BODY.weight(if on { 700 } else { 500 }));
                });
                ui.a11y_name(&press.handle, name);
                if on && phone {
                    ui.canvas_over(&press.handle, |paint, rect| paint.fill(Rect::new(rect.x, rect.y + rect.h - 3.0, rect.w, 3.0), Fill::new(kit::ink(TEXT))));
                } else if on {
                    kit::left_bar(ui, &press.handle, 3.0, TEXT, 0.0);
                }
                if press.clicked { next = Some(Route::System { query: SystemQuery::default(), anchor: Some(id.into()) }); }
            }
        });
        ui.a11y_name(&nav, "System");
        next
    }

    pub(crate) fn draw_machine(&mut self, ui: &mut Ui, store: &Store, id: &str) -> Option<Route> {
        let next = self.machines.draw_detail(ui, store, id, &mut self.sign_in);
        self.draw_sign_in(ui);
        next
    }

    fn draw_sign_in(&mut self, ui: &mut Ui) {
        let Some(sign_in) = &self.sign_in else { return };
        let settings = &mut self.settings;
        let state = settings.login.as_ref().filter(|login| login.target == sign_in.target).map(|login| login.state);
        let done = state == Some(LoginState::Done);
        let open = kit::sheet(ui, "agent-sign-in", &sign_in.title, 520.0, |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                ui.label(&sign_in.title, kit::TITLE.role(Role::Heading));
                ui.label(&sign_in.body, META.grow().wrap());
            });
            if state.is_some() { settings.draw_login(ui); }
            if state == Some(LoginState::Waiting) { return; }
            if sign_in.methods.is_empty() {
                ui.label(&sign_in.by_hand, META.grow().wrap());
                return;
            }
            ui.row(Node::row().w(Size::Grow).gap(S[1]).wrap().justify(Justify::End), |ui| {
                for (index, (method, label)) in sign_in.methods.iter().enumerate() {
                    if kit::button(ui, index as i64, label, if index == 0 { Level::Primary } else { Level::Edge }).clicked {
                        settings.start_login(sign_in.target.clone(), method.clone());
                    }
                }
            });
        });
        if !open || done {
            if state == Some(LoginState::Waiting) { settings.cancel_login(); }
            self.sign_in = None;
            ui.request_frame();
        }
    }

    pub(crate) fn draw(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        query: &SystemQuery,
        anchor: Option<&str>,
    ) -> Option<Route> {
        let route = Route::System { query: query.clone(), anchor: anchor.map(Into::into) };
        let selected = self.section(&route);
        let section = match anchor {
            Some("notifications") => Some(SettingsSection::Notifications),
            Some("sharing") => Some(SettingsSection::Sharing),
            Some("agents") => Some(SettingsSection::Agents),
            Some("problems") => Some(SettingsSection::Problems),
            _ => None,
        };
        let requested = section.map(|section| SettingsReveal {
            section,
            sign_ins: self.settings.agents.as_ref().map(Vec::len),
            account: self.settings.account.is_some(),
            notifications: self.settings.notifications.is_some(),
            network: (self.settings.network.is_some(), self.settings.network_needs_update),
        });
        if requested.is_none() { self.reset_reveal(); }
        let mut next = None;
        let mut heading = None;
        let content = kit::page(ui, SECTIONS[selected].0, |ui| {
            if kit::phone() {
                ui.row(Node::row().w(Size::Grow).margin(Edges::new(0.0, S[4] - S[7], 0.0, S[5])), |ui| next = self.draw_nav(ui, &route));
            }
            if selected == 0 {
                match self.usage.draw(ui, Range::from_query(query.range.as_deref())) {
                    Some(Request::Range(range)) => {
                        let query = SystemQuery { range: Some(range.parameter().into()), ..query.clone() };
                        next = Some(Route::System { query, anchor: Some("usage".into()) });
                    }
                    Some(Request::SignIn(sign_in)) => self.sign_in = Some(sign_in),
                    None => (),
                }
            } else if selected == 1 {
                next = self.machines.draw(ui, store).or(next.take());
            } else if let Some(pane) = anchor
                .and_then(Pane::from_anchor)
                .filter(|pane| *pane != Pane::Memory || self.memory_available)
            {
                if matches!(pane, Pane::Vault | Pane::Git) {
                    self.settings.draw_git_login(ui);
                }
                if pane == Pane::Vault {
                    self.settings.draw_shared_agents(ui);
                }
                let linked_connection = matches!(pane, Pane::Vault | Pane::Connections);
                if linked_connection && self.settings.panes.draw_connection_return(ui, query.oauth_login.as_deref(), query.callback.as_deref()) {
                    next = Some(Route::System {
                        query: SystemQuery { callback: None, oauth_login: None, connection: None, ..query.clone() },
                        anchor: Some(pane.anchor().into()),
                    });
                }
                let displayed = if pane == Pane::Vault && query.connection.is_some() { Pane::Connections } else { pane };
                if let Some(pane) = self.settings.panes.draw(ui, displayed, query.connection.as_deref()) {
                    next = Some(Route::System {
                        query: query.clone(),
                        anchor: Some(pane.anchor().into()),
                    });
                }
                if let Some(id) = self.settings.panes.take_memory_source() {
                    next = Some(Route::Thread { id, context: None });
                }
            } else {
                let headings = self.settings.draw(ui);
                let (problems, picked) = self.problems.draw(ui, query, section == Some(SettingsSection::Problems));
                if let Some(query) = picked {
                    next = Some(Route::System { query, anchor: Some("problems".into()) });
                }
                heading = match section {
                    Some(SettingsSection::Notifications) => headings.notifications,
                    Some(SettingsSection::Sharing) => headings.sharing,
                    Some(SettingsSection::Agents) => headings.agents,
                    Some(SettingsSection::Problems) => Some(problems),
                    None => None,
                };
                if ui.button("open-vault", "Vault", &Button::DEFAULT).clicked {
                    next = Some(Route::System {
                        query: query.clone(),
                        anchor: Some("vault".into()),
                    });
                }
                if ui.button("open-omp", "Oh My Pi", &Button::DEFAULT).clicked {
                    next = Some(Route::System {
                        query: query.clone(),
                        anchor: Some("omp".into()),
                    });
                }
            }
        });
        if self.revealed != requested {
            if let Some(heading) = heading {
                ui.reveal_descendant(&content, &heading);
                self.revealed = requested;
            }
        }
        self.draw_sign_in(ui);
        next
    }
}
