use app_core::readers::machines::UpdateStatus;
use app_core::store::{Gateway, Store};
use pxui::geom::Edges;
use pxui::ui::{Align, key_of, Justify, Node, Size};
use pxui::{Label, Pressable, Role, Ui};

use super::ledger::{self, Line};
use super::machine_jobs::{MachineAction, Maintenance, MaintenanceUi};
use crate::kit::{self, Answer, BODY, CTL, META, S, TEXT2};
use crate::{Route, SessionQuery, SystemQuery};

#[derive(Default)]
pub struct Machines {
    rows: Vec<Machine>,
    loaded: bool,
    confirming: Option<Confirm>,
    mesh: Option<(Box<str>, bool)>,
    update_all: Count,
    running: Count,
    maintenance: MaintenanceUi,
}

/// A machine with every word its row and its page can show, prepared when its state is read.
#[derive(Default)]
pub struct Machine {
    pub gateway: Gateway,
    pub local: bool,
    /// Listed on the mesh, so it has a page.
    pub member: bool,
    /// Approved here: it syncs and can be removed.
    pub enrolled: bool,
    pub can_add: bool,
    pub can_manage: bool,
    pub can_stop: bool,
    pub needs_update: bool,
    /// The release it can update to.
    pub latest: Option<Box<str>>,
    /// "Update to 0.15.3", or "Update" when the release is not known.
    pub update_label: Box<str>,
    /// What needs a look, on one line; the second leaves out the update under way.
    pub words: Box<str>,
    pub updating_words: Box<str>,
    /// Why it stopped syncing.
    pub error: Option<Box<str>>,
    pub detail: Option<MachineDetail>,
    pub maintenance: Maintenance,
}

#[derive(Default)]
pub struct MachineDetail {
    pub failure: Option<app_core::client::Error>,
    pub state: Box<str>,
    pub system: Option<Box<str>>,
    pub disk: Option<Box<str>>,
    pub low_disk: Option<Box<str>>,
    pub agentpack: Option<Box<str>>,
    pub checks_accounts: bool,
    pub clis: Vec<Cli>,
    pub missing: Option<Box<str>>,
}

pub struct Cli {
    pub harness: Box<str>,
    pub name: Box<str>,
    pub note: Box<str>,
    /// Ways to sign in, as ID and name; empty unless it is signed out.
    pub methods: Vec<(Box<str>, Box<str>)>,
    pub sign_out: bool,
}

/// A counted phrase, rebuilt only when its number changes.
#[derive(Default)]
struct Count(Option<usize>, String);

impl Count {
    fn set(&mut self, count: usize, text: impl FnOnce() -> String) {
        if self.0 != Some(count) { *self = Self(Some(count), text()); }
    }
}

struct Confirm {
    title: Box<str>,
    body: Box<str>,
    action: &'static str,
    danger: bool,
    then: Then,
}

enum Then {
    Mesh(Box<str>, bool),
    Act(MachineAction),
}

fn sessions(count: usize) -> String { format!("{count} running session{}", if count == 1 { "" } else { "s" }) }

impl Machines {
    pub fn replace(&mut self, rows: Vec<Machine>) {
        for row in &rows {
            self.maintenance.observe(row);
        }
        self.rows = rows;
        self.loaded = true;
    }

    pub fn take_action(&mut self) -> Option<MachineAction> { self.maintenance.take_action() }

    pub fn take_poll(&mut self) -> Option<Box<str>> { self.maintenance.take_poll() }

    pub fn update_started(&mut self, node: &str, status: Option<&UpdateStatus>) { self.maintenance.start(node, status); }

    pub fn update_polled(&mut self, node: &str, status: Option<&UpdateStatus>, version: Option<&str>) {
        self.maintenance.polled(node, status, version);
    }

    pub fn worktree_done(&mut self, node: &str) { self.maintenance.worktree_done(node); }

    pub(crate) fn schedule(&self, ui: &mut Ui) { self.maintenance.schedule(ui); }

    pub fn take_mesh_change(&mut self) -> Option<(Box<str>, bool)> { self.mesh.take() }

    fn draw_confirm(&mut self, ui: &mut Ui) {
        let Some(confirm) = &self.confirming else { return };
        match kit::confirm(ui, "machine-confirm", &confirm.title, &confirm.body, confirm.action, confirm.danger) {
            Answer::Open => return,
            Answer::Cancelled => self.confirming = None,
            Answer::Confirmed => {
                // The machine may have changed while the question was open.
                match self.confirming.take().map(|confirm| confirm.then) {
                    Some(Then::Mesh(id, add)) if self.rows.iter().any(|row| row.gateway.id == id && if add { row.can_add } else { row.enrolled && row.can_manage }) => {
                        self.mesh = Some((id, add));
                    }
                    Some(Then::Act(action)) => self.maintenance.act(&self.rows, action),
                    _ => (),
                }
            }
        }
        ui.request_frame();
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, store: &Store) -> Option<Route> {
        let mut next = None;
        let outdated = self.rows.iter().filter(|row| row.latest.is_some() && row.member).count();
        self.update_all.set(outdated, || format!("Update all ({outdated})"));
        ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
            // A phone names the section in the words above it.
            if kit::phone() { ui.node("space", Node::DEFAULT.w(Size::Grow)); } else { kit::headline(ui, "Machines", true); }
            if outdated > 0 {
                if kit::word(ui, "update-all", &self.update_all.1).clicked {
                    // This gateway goes last: updating it interrupts the others' requests.
                    for local in [false, true] {
                        for row in self.rows.iter().filter(|row| row.local == local && row.member && row.latest.is_some()) {
                            self.maintenance.update(&row.gateway.id);
                        }
                    }
                }
            }
        });
        if !self.loaded && store.gateways.is_empty() {
            ui.column(Node::column().padding(Edges::ZERO.t(S[4])), |ui| kit::working_line(ui));
            return None;
        }
        let list = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(if kit::phone() { 0.0 } else { S[4] })).role(Role::List), |ui| {
            if !kit::phone() { line(ui, |ui, column| { ui.label(["Name", "Online", "Running", "Version", ""][column], *META); }); }
            let running = |id: &str| store.sessions.iter().filter(|row| row.running && row.node_id.as_ref() == id).count();
            for (index, row) in self.rows.iter().enumerate() {
                let job = self.maintenance.job(&row.gateway.id);
                let mut add = false;
                let words = if job.is_some() { &row.updating_words } else { &row.words };
                ui.id(index as i64, |ui| next = machine_line(ui, &row.gateway, state(store, &row.gateway, row.local), row.member, words, job, running(&row.gateway.id), |ui| {
                    add = row.can_add && kit::word(ui, "add", if row.member { "Approve" } else { "Add to sync" }).clicked;
                }).or(next.take()));
                if add {
                    let name = &row.gateway.name;
                    self.confirming = Some(Confirm {
                        title: format!("Add {name} to this mesh?").into(),
                        body: format!("{name} gets shared accounts and password hashes, chat history, limits, Library data and MCP logins. Add this machine on {name} too to start syncing.").into(),
                        action: "Add",
                        danger: false,
                        then: Then::Mesh(row.gateway.id.clone(), true),
                    });
                }
            }
            // Names known from the chats, until the machines themselves are read.
            for (index, row) in store.gateways.iter().enumerate().filter(|_| !self.loaded) {
                ui.id(index as i64, |ui| next = machine_line(ui, row, state(store, row, false), true, "", None, running(&row.id), |_| ()).or(next.take()));
            }
        });
        ui.a11y_name(&list, "Machines");
        self.draw_confirm(ui);
        next
    }

    pub(crate) fn draw_detail(&mut self, ui: &mut Ui, store: &Store, id: &str, sign_in: &mut Option<super::SignIn>) -> Option<Route> {
        let mut next = None;
        kit::page_of_parts(ui, "machine-detail", |ui| {
            let row = self.rows.iter().find(|row| row.gateway.id.as_ref() == id && row.member);
            let Some(gateway) = row.map(|row| &row.gateway).or_else(|| store.gateways.iter().find(|row| row.id.as_ref() == id)) else {
                if !self.loaded { return kit::working_line(ui); }
                ui.label("Not on this mesh", kit::TITLE.role(Role::Heading));
                ui.label_fmt(format_args!("{id} isn't on this mesh."), *BODY);
                if kit::value(ui, "back-to-machines", "Machines", *BODY, *CTL).clicked {
                    next = Some(Route::System { query: SystemQuery::default(), anchor: Some("machines".into()) });
                }
                return;
            };
            kit::headline(ui, &gateway.name, false);
            let Some(row) = row else { return };
            let detail = row.detail.as_ref();
            if self.maintenance.draw_update(ui, row) {
                next = Some(Route::System { query: SystemQuery::default(), anchor: Some("problems".into()) });
            }
            if let Some(error) = detail.and_then(|detail| detail.failure.as_ref()).filter(|_| self.maintenance.job(id).is_none()) {
                if kit::read_failure(ui, "retry-machine-detail", "Couldn't read details", error) {
                    self.maintenance.queue(MachineAction::ReadDetails(id.into()));
                }
            }
            if let Some(low) = detail.and_then(|detail| detail.low_disk.as_ref()) {
                ui.label(low, BODY.weight(600).grow().wrap());
            }
            let running = store.sessions.iter().filter(|row| row.running && row.node_id.as_ref() == id).count();
            self.running.set(running, || format!("{running} running"));
            let name = &row.gateway.name;
            ledger::group(ui, "This machine", Line::Fact, |ui| {
                let state = state(store, gateway, row.local);
                ledger::fact(ui, "State", detail.filter(|_| !store.offline()).map_or(state, |detail| &detail.state));
                if running == 0 { ledger::fact(ui, "Running", "None"); } else { ledger::row(ui, "Running", "", Line::Acts, |ui| {
                    if kit::value(ui, "running", &self.running.1, *BODY, *CTL).clicked {
                        next = Some(Route::Sessions { filters: SessionQuery { on: Some(id.into()), ..Default::default() } });
                    }
                }); }
                let Some(detail) = detail else { return };
                for (label, value) in [("System", &detail.system), ("Disk", &detail.disk), ("agentpack", &detail.agentpack)] {
                    if let Some(value) = value { ledger::fact(ui, label, value); }
                }
                if detail.checks_accounts && row.gateway.online {
                    ledger::row(ui, "CLI accounts", "", Line::Acts, |ui| {
                        if kit::word(ui, "check-accounts", "Check").clicked { self.maintenance.queue(MachineAction::CheckAccounts(id.into())); }
                    });
                }
                if row.enrolled && row.can_manage {
                    if row.gateway.online {
                        ledger::row(ui, "Sync", "", Line::Acts, |ui| {
                            if kit::word(ui, "sync-now", "Sync now").clicked { self.maintenance.queue(MachineAction::Sync(id.into())); }
                        });
                    }
                    ledger::row(ui, "Mesh", "", Line::Acts, |ui| {
                        if ledger::danger_word(ui, "remove-peer", "Remove…") {
                            self.confirming = Some(Confirm {
                                title: format!("Remove {name} from the mesh?").into(),
                                body: format!("Stops syncing with {name}. Both machines keep what they already have, including MCP logins: sign out of OAuth logins in Vault and rotate other credentials at their providers.").into(),
                                action: "Remove",
                                danger: true,
                                then: Then::Mesh(id.into(), false),
                            });
                        }
                    });
                }
                if row.can_stop {
                    ledger::row(ui, "Running chats", "", Line::Acts, |ui| {
                        if ledger::danger_word(ui, "stop-chats", "Stop all…") {
                            self.confirming = Some(Confirm {
                                title: format!("Stop all chats on {name}?").into(),
                                body: format!("{} on {name} may stop, including in-progress turns. Shells and chats owned by another device keep running.", sessions(running)).into(),
                                action: "Stop all chats",
                                danger: true,
                                then: Then::Act(MachineAction::StopChats),
                            });
                        }
                    });
                    ledger::row(ui, "Gateway", "", Line::Acts, |ui| {
                        if ledger::danger_word(ui, "stop-gateway", "Stop…") {
                            self.confirming = Some(Confirm {
                                title: format!("Stop the gateway on {name}?").into(),
                                body: format!("Browser access to {name} disconnects. {} keep running in the CLI. Run ap gateway start on {name} to reconnect.", sessions(running)).into(),
                                action: "Stop gateway",
                                danger: true,
                                then: Then::Act(MachineAction::StopGateway),
                            });
                        }
                    });
                }
            });
            if let Some(remove) = self.maintenance.draw_worktrees(ui, row) {
                let discard = remove.tree.dirty + remove.tree.untracked > 0;
                self.confirming = Some(Confirm {
                    title: remove.confirm.0.clone(),
                    body: remove.confirm.1.clone(),
                    action: if discard { "Discard and remove" } else { "Remove" },
                    danger: true,
                    then: Then::Act(MachineAction::Worktrees(id.into(), app_core::readers::machines::WorktreeAction::Remove { path: remove.tree.path.clone(), discard })),
                });
            }
            let Some(detail) = detail else { return };
            let line = |cli: &Cli| if cli.sign_out || !cli.methods.is_empty() { Line::Acts } else { Line::Plain };
            ledger::group(ui, "CLIs", detail.clis.first().map_or(Line::Plain, line), |ui| {
                for cli in &detail.clis {
                    ui.id(key_of(0, &cli.harness), |ui| ledger::row(ui, &cli.name, &cli.note, line(cli), |ui| {
                        if !cli.methods.is_empty() && kit::word(ui, "sign-in", "Sign in").clicked {
                            *sign_in = Some(super::SignIn::new(&cli.harness, &cli.name, name, (!row.local).then(|| id.into()), true, &cli.methods));
                        }
                        if cli.sign_out && kit::word(ui, "sign-out", "Sign out…").clicked {
                            self.confirming = Some(Confirm {
                                title: format!("Sign {} out on {name}?", cli.name).into(),
                                body: format!("Signs {} out on {name} and stops future sharing from this machine. Enrolled peers keep their own copy until signed out there. Running chats keep their session until they stop.", cli.name).into(),
                                action: "Sign out",
                                danger: true,
                                then: Then::Act(MachineAction::SignOut(id.into(), cli.harness.clone())),
                            });
                        }
                    }));
                }
                if let Some(missing) = &detail.missing {
                    ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[2])), |ui| { ui.label(missing, META.grow().wrap()); });
                }
            });
        });
        self.draw_confirm(ui);
        next
    }
}

const COLUMNS: [f32; 4] = [64.0, 72.0, 80.0, 128.0];

/// The table's columns: the name takes the rest.
fn line(ui: &mut Ui, mut cell: impl FnMut(&mut Ui, usize)) {
    if kit::phone() {
        ui.column(Node::column().w(Size::Grow).min_h(*kit::ROW_LIST).pad_y(S[3]).justify(Justify::Center), |ui| {
            cell(ui, 0);
            ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Center), |ui| {
                cell(ui, 1);
                cell(ui, 2);
                ui.row(Node::row().w(Size::Grow).justify(Justify::End), |ui| cell(ui, 4));
            });
        });
        return;
    }
    ui.row(Node::row().w(Size::Grow).min_h(*kit::ROW_LIST).gap(S[4]).align(Align::Center), |ui| {
        ui.column(Node::column().w(Size::Grow), |ui| cell(ui, 0));
        for (index, width) in COLUMNS.into_iter().enumerate() {
            let end = if index == 3 { Justify::End } else { Justify::Start };
            ui.row(Node::row().w_px(width).justify(end), |ui| cell(ui, index + 1));
        }
    });
}

/// Without a network this machine is the one offline, and nothing is known of the others.
fn state(store: &Store, gateway: &Gateway, local: bool) -> &'static str {
    match (store.offline(), local) {
        (true, true) => "Offline",
        (true, false) => "Unknown",
        _ => if gateway.online { "Online" } else { "Offline" },
    }
}

fn machine_line(
    ui: &mut Ui, gateway: &Gateway, state: &str, member: bool, words: &str, job: Option<(&'static str, std::time::Instant)>, running: usize, mut action: impl FnMut(&mut Ui),
) -> Option<Route> {
    let mut open = false;
    let color = if gateway.online { kit::TEXT } else { TEXT2 };
    line(ui, |ui, column| match column {
        0 => {
            let name: Label = BODY.color(color).grow().ellipsis();
            if member {
                let press = ui.pressable("open", Node::row().w(Size::Grow).role(Role::Link), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label(&gateway.name, name.weight(700)); });
                ui.a11y_name(&press.handle, &gateway.name);
                open = press.clicked;
            } else {
                ui.label(&gateway.name, name);
            }
            if !words.is_empty() { ui.label(words, META.grow().ellipsis()); }
            if let Some((label, since)) = job { super::working(ui, label, since); }
        }
        1 => { ui.label(state, BODY.color(color)); }
        2 => if running > 0 { ui.label_fmt(format_args!("{running}{}", if kit::phone() { " running" } else { "" }), *BODY); },
        3 => { ui.label(gateway.version.as_deref().unwrap_or_default(), BODY.color(TEXT2).grow().ellipsis()); }
        _ => action(ui),
    });
    open.then(|| Route::Machine { id: gateway.id.clone() })
}
