//! An agent's page (web crew/agent-page.tsx): its charter, MCP access, triggers and memory.
use super::face::{face, Mood};
use super::list::MenuOf;
use crate::shell::build_list::press_point;
use super::{harness_name, machine_name, project_label, Action, Agent, Builds, Crew};
use crate::kit::{self, BODY, CTL, HERO, META, S, SMALL, TEXT, TEXT2};
use crate::settings::Panes;
use crate::system::ledger::{self, group, group_with, wide, Line, SUBJECT};
use crate::Route;
use app_core::client::ErrorKind;
use app_core::readers::crew::{Wake, WakeRun};
use app_core::store::Store;
use app_core::time::{now_ms, short_age, utc_time_ms};
use pxui::ui::{key_of, Align, Edges, Node, Size};
use pxui::{Fill, Handle, Pressable, Rect, Role, Ui};

/// The column of a state before its name.
const STATE: f32 = 96.0;

/// The name of a server address: the company part of its host.
fn server_name(address: &str) -> String {
    let host = address.split_once("://").map_or(address, |(_, rest)| rest).split(['/', ':', '?']).next().unwrap_or(address);
    let host = host.strip_prefix("mcp.").or_else(|| host.strip_prefix("api.")).unwrap_or(host);
    let name = host.rsplit('.').nth(1).unwrap_or(host);
    if name == "githubcopilot" { return "GitHub".into(); }
    let mut letters = name.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

impl Crew {
    pub(super) fn draw_agent(&mut self, ui: &mut Ui, store: &Store, id: &str, memory: &mut Panes) -> Option<Route> {
        let mut next = None;
        kit::page(ui, "crew-pane", |ui| {
            if kit::word(ui, "back", "‹ Crew").clicked { next = Some(Route::Crew { saved: None }); }
            ui.node("gap", Node::DEFAULT.h_px(S[1]));
            let Some(agent) = self.agent(id) else {
                ui.label("No such agent", HERO.role(Role::Heading));
                return;
            };
            let editable = !agent.retired;
            ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center).padding(Edges::ZERO.b(S[6])), |ui| {
                face(ui, "face", &agent.look, "", 48.0, Mood::Idle);
                ui.column(Node::column().w(Size::Grow), |ui| {
                    ui.label(&agent.name, HERO.role(Role::Heading));
                    ui.label(&agent.job, BODY.grow().wrap());
                });
                // The words stand at the top of the line, beside the name.
                ui.row(kit::FIT.h(Size::Grow).gap(S[3]), |ui| {
                    if let Some(workspace) = &agent.workspace {
                        if kit::word(ui, "agent-packages", "Packages").clicked {
                            next = Some(Route::Project { machine: workspace.machine.clone(), folder: workspace.directory.clone(), install: false, find: Some("".into()) });
                        }
                    }
                    if editable && kit::word(ui, "edit-agent", "Edit").clicked { next = Some(Route::CrewEdit { id: agent.id.clone() }); }
                });
            });
            group(ui, "Charter", Line::Plain, |ui| charter(ui, store, agent));
            if editable { next = self.draw_connections(ui, id).or(next.take()); }
            next = self.draw_wakes(ui, id).or(next.take());
            let Some(agent) = self.agent(id) else { return };
            group(ui, "Memory", if memory.history { Line::Fact } else { Line::Acts }, |ui| memory.draw_agent_memory(ui, agent, &self.threads));
        });
        self.draw_wake_editor(ui);
        next
    }

    fn draw_connections(&mut self, ui: &mut Ui, id: &str) -> Option<Route> {
        let agent = self.agent(id)?;
        let (mut next, mut change, mut read) = (None, None, false);
        let current = self.connector_change.as_ref().filter(|(owner, _)| owner == &agent.id).map_or(agent.connectors.as_slice(), |(_, ids)| ids.as_slice());
        let vault = || Route::System { query: Default::default(), anchor: Some("connections".into()) };
        let mut connect = false;
        group_with(ui, "MCP access", Line::Plain, |ui| {
            if !wide(ui) { connect |= kit::word(ui, "connect-server", "Connect server").clicked; return; }
            // It shares the margin with the head, so its words stand on two lines.
            let press = ui.pressable("connect-server", Node::row().w_px(48.0).role(Role::Button).margin(Edges::ZERO.l(-1.5)).padding(Edges::ZERO.t(4.5)), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
                ui.label("Connect server", SMALL.weight(700).line_height(19.5).align(pxui::TextAlign::Center).grow().wrap());
            });
            ui.a11y_name(&press.handle, "Connect server");
            connect |= press.clicked;
        }, |ui| {
            ui.row(Node::row().w(Size::Grow).padding(if wide(ui) { Edges::ZERO.t(7.0).b(1.7) } else { Edges::ZERO }), |ui| { ui.label_fmt(format_args!("Allow Vault connections in {}’s Crew chats and builds. Project packages have their own settings.", agent.name), META.grow().wrap()); });
            match &self.connections {
                Some(Ok(rows)) => {
                    if rows.is_empty() { ui.label("No remote connections", BODY.line_height(19.25)); }
                    for row in rows {
                        ui.id(key_of(0, &row.id), |ui| {
                            let server = server_name(row.server.as_deref().unwrap_or_default());
                            let label = if row.label.is_empty() { server.as_str() } else { row.label.as_ref() };
                            let enabled = current.contains(&row.id);
                            let needs_login = row.status.as_ref() == "needs_login";
                            state_row(ui, label, if needs_login { "Sign-in required" } else { &server }, |ui| {
                                if needs_login && kit::word(ui, "manage-sign-in", "Manage sign-in").clicked { next = Some(vault()); }
                                if (enabled || !needs_login) && on_off(ui, label, enabled) && self.connector_change.is_none() { change = Some((row.id.clone(), !enabled)); }
                            });
                        });
                    }
                    for missing in current.iter().filter(|id| !rows.iter().any(|row| &row.id == *id)) {
                        ui.id(key_of(0, missing), |ui| ledger::row(ui, "Connection unavailable", "", Line::Acts, |ui| {
                            if kit::word(ui, "remove-grant", "Remove grant").clicked && self.connector_change.is_none() { change = Some((missing.clone(), false)); }
                        }));
                    }
                }
                Some(Err(error)) => ledger::row(ui, error.kind.unavailable_label().unwrap_or("Couldn't load MCP connections"), "", Line::Acts, |ui| {
                    if error.kind != ErrorKind::NeedsUpdate { read |= kit::word(ui, "retry-connections", "Retry").clicked; }
                }),
                None => {}
            }
        });
        if let Some((changed, enabled)) = change {
            let mut ids = current.to_vec();
            if enabled { ids.push(changed); } else { ids.retain(|id| *id != changed); }
            let (agent, rev) = (agent.id.clone(), agent.rev);
            self.connector_change = Some((agent.clone(), ids.clone()));
            self.action = Some(Action::ChangeConnectors { agent, rev, ids });
        }
        if read { self.action = Some(Action::ReadConnections); }
        if connect { next = Some(vault()); }
        next
    }

    fn draw_wakes(&mut self, ui: &mut Ui, agent: &str) -> Option<Route> {
        let wakes = self.wakes.take()?;
        let mut next = None;
        if wakes.iter().any(|wake| wake.agent_id.as_ref() == agent) {
            let now = now_ms();
            ui.repaint_after(60.0);
            group(ui, "Triggers", Line::Acts, |ui| {
                for wake in wakes.iter().filter(|row| row.agent_id.as_ref() == agent) {
                    ui.id(key_of(0, &wake.id), |ui| next = self.draw_wake(ui, wake, now).or(next.take()));
                }
            });
        }
        self.wakes = Some(wakes);
        next
    }

    fn draw_wake(&mut self, ui: &mut Ui, wake: &Wake, now: u64) -> Option<Route> {
        let mut next = None;
        let wide = wide(ui);
        let paused = !wake.enabled && wake.failures > 0;
        let meta = META.line_height(20.0);
        let mut toggle = false;
        let node = Node::row().w(Size::Grow).gap(S[4]).flags(crate::chat::CONTEXT_HIT);
        let item = ui.node("wake", if wide { node.pad_y(S[2]) } else { node.align(Align::Center).pad_y(S[1]).min_h(*kit::ROW_LIST) });
        ui.within(&item, &mut |ui| {
            let state = |ui: &mut Ui, toggle: &mut bool| {
                ui.row(if wide { Node::row().w_px(STATE) } else { kit::FIT }, |ui| {
                    if paused { return; }
                    let word = if wake.enabled { "On" } else { "Off" };
                    let press = ui.pressable("wake-state", kit::FIT.role(Role::Button).h_px(*CTL).min_w(32.0).align(Align::Center), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
                        let style = SMALL.weight(650).color(if wake.enabled { TEXT } else { TEXT2 });
                        let text = ui.label(word, style);
                        kit::underline(ui, &text, style);
                    });
                    ui.a11y_name(&press.handle, &wake.name);
                    *toggle |= press.clicked;
                });
            };
            if wide { state(ui, &mut toggle); }
            ui.column(if wide { Node::column().w_px(SUBJECT).padding(Edges::ZERO.t(3.6)) } else { Node::column().w(Size::Grow) }, |ui| {
                let words = format!("{} · {}", wake.name, when(wake));
                let line = BODY.line_height(20.0).grow().wrap();
                let text = ui.label(&words, line);
                let _ = ui.text_line_box(&text, &words, line, &[pxui::TextSpan::new(wake.name.len() as u32, words.len() as u32).color(kit::ink(TEXT2))]);
                if paused {
                    ui.row(kit::FIT.gap(S[2]).align(Align::Center), |ui| {
                        ui.label_fmt(format_args!("Paused after {} failures ·", wake.failures), meta.color(TEXT));
                        toggle |= kit::text_button(ui, "resume", "Resume", meta.color(TEXT).weight(700), TEXT, if wide { 20.0 } else { *CTL }, true).clicked;
                    });
                }
                let at = |at: Option<&str>| at.and_then(utc_time_ms).map(|at| if at <= now { format!("{} ago", short_age(at, now)) } else { (self.clock.0)(at) });
                let due = at(wake.next_due.as_deref()).or_else(|| (wake.kind.as_ref() == "build_finished").then(|| "when one ends".into())).filter(|_| wake.enabled);
                let last = [at(wake.last_slot.as_deref()), wake.last_status.as_deref().filter(|text| !text.is_empty()).map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join(", ");
                let rest = [due.map(|due| format!("next {due}")), (!last.is_empty()).then(|| format!("last {last}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let style = meta.grow().wrap();
                match self.threads.iter().find(|row| row.id == wake.thread_id) {
                    // One text, so the title wraps with the rest.
                    Some(thread) => {
                        let line = format!("{} · {rest}", thread.title());
                        let open = ui.pressable("wake-thread", Node::row().w(Size::Grow).role(Role::Link), &Pressable::DEFAULT, |ui, state| {
                            let text = ui.label(&line, style);
                            let title = pxui::TextSpan::new(0, thread.title().len() as u32);
                            if state.hovered { let _ = ui.text_line_box(&text, &line, style, &[title.underline(kit::ink(TEXT2))]); }
                        });
                        ui.a11y_name(&open.handle, thread.title());
                        if open.clicked { next = Some(Route::Thread { id: thread.id.clone(), context: None }); }
                    }
                    None => { ui.label(&rest, style); }
                }
                if let Some((_, since)) = self.running_wake.as_ref().filter(|(id, _)| id == &wake.id) { crate::chat::working(ui, *since, "Running trigger"); }
            });
            let run = kit::quiet(ui, "run-wake", "Run now");
            ui.a11y_name(&run.handle, &format!("Run {} now", wake.name));
            if run.clicked && self.running_wake.is_none() {
                self.running_wake = Some((wake.id.clone(), ui.now()));
                // A run whose answer was lost keeps its key, so it never runs twice.
                let retry = self.retry_wake.as_ref().filter(|run| run.id == wake.id).cloned();
                self.action = Some(Action::RunWake(retry.unwrap_or_else(|| WakeRun::new(wake.id.clone()))));
            }
            if !wide { state(ui, &mut toggle); }
        });
        if paused { waits(ui, &item); }
        if pxui::ui::context_clicked(&ui.signal(&item)) { self.menu = Some((MenuOf::Wake(wake.id.clone()), press_point(ui, &item))); }
        if toggle { self.action = Some(Action::SaveWake(super::wakes::toggled(wake))); }
        next
    }
}

/// The lime bar in the margin of a row that waits for the person.
fn waits(ui: &mut Ui, row: &Handle) {
    ui.canvas_over(row, |paint, rect| paint.fill(Rect::new(rect.x - S[5], rect.y, 6.0, rect.h), Fill::new(kit::ink(kit::SIGNAL))));
}

/// A name and its value: side by side, on a phone the value under the name.
pub(super) fn pair(ui: &mut Ui, align: Align, h: f32, mut f: impl FnMut(&mut Ui)) {
    let node = if kit::phone() { Node::column() } else { Node::row().align(align) };
    let pair = ui.node("pair", node.w(Size::Grow).min_h(h).gap(S[2]));
    ui.within(&pair, &mut |ui| f(ui));
}

fn charter(ui: &mut Ui, store: &Store, agent: &Agent) {
    let body = BODY.line_height(20.0).grow().wrap();
    ui.column(Node::column().w(Size::Grow).gap(S[2]).padding(Edges::ZERO.t(if wide(ui) { 6.0 } else { 0.0 })), |ui| {
        let line = |ui: &mut Ui, name: &str, f: &mut dyn FnMut(&mut Ui)| {
            ui.id(key_of(0, name), |ui| { pair(ui, Align::Start, 0.0, |ui| {
                ui.label(name, META.line_height(20.0).w_px(120.0));
                ui.column(Node::column().w(Size::Grow), |ui| f(ui));
            }); });
        };
        if !agent.handles.is_empty() { line(ui, "Handles", &mut |ui| for text in &agent.handles { ui.label(text, body); }); }
        for (name, text) in [("Hands off", &agent.hands_off), ("Done when", &agent.done_when)] {
            if !text.is_empty() { line(ui, name, &mut |ui| { ui.label(text, body); }); }
        }
        line(ui, "Builds", &mut |ui| {
            let count = agent.builds_max.unwrap_or(1);
            match agent.builds {
                Builds::Never => ui.label("never", body),
                Builds::Ask => ui.label_fmt(format_args!("asks first · {count} at a time"), body),
                Builds::Auto => ui.label_fmt(format_args!("starts on its own · {count} at a time"), body),
            };
        });
        line(ui, "Build scope", &mut |ui| scope(ui, store, &agent.projects, &agent.exclude_projects, &agent.exclude_machines, &mut |ui, _, f| f(ui)));
        line(ui, "Coding agent", &mut |ui| {
            let harness = if agent.harness.is_empty() { "Auto" } else { harness_name(&agent.harness) };
            if agent.model.is_empty() { ui.label(harness, body); } else { ui.label_fmt(format_args!("{harness} · {}", agent.model), body); }
        });
    });
}

/// A limit on where builds run.
#[derive(Clone, Copy)]
pub(super) enum Limit {
    All,
    Only(usize),
    NotProject(usize),
    NotMachine(usize),
}

/// Draws one line of a build scope with the words it is given.
type ScopeLine<'a> = &'a mut dyn FnMut(&mut Ui, Limit, &mut dyn FnMut(&mut Ui));

pub(super) fn scope(ui: &mut Ui, store: &Store, only: &[app_core::readers::crew::AgentProject], projects: &[Box<str>], machines: &[Box<str>], line: ScopeLine<'_>) {
    let body = BODY.line_height(20.0);
    if only.is_empty() { line(ui, Limit::All, &mut |ui| { ui.label("All projects and machines", body); }); }
    for (index, project) in only.iter().enumerate() {
        line(ui, Limit::Only(index), &mut |ui| {
            ui.row(kit::FIT, |ui| {
                ui.label_fmt(format_args!("Only {}", project_label(&project.project_key)), body);
                if project.machines.is_empty() { return; }
                let names: Vec<_> = project.machines.iter().map(|node| machine_name(store, node)).collect();
                ui.label_fmt(format_args!(" on {}", names.join(", ")), body.color(TEXT2).wrap());
            });
        });
    }
    for (index, key) in projects.iter().enumerate() { line(ui, Limit::NotProject(index), &mut |ui| { ui.label_fmt(format_args!("Excluding {}", project_label(key)), body); }); }
    for (index, node) in machines.iter().enumerate() { line(ui, Limit::NotMachine(index), &mut |ui| { ui.label_fmt(format_args!("Excluding {}", machine_name(store, node)), body); }); }
}

/// A row that begins with its state.
fn state_row(ui: &mut Ui, label: &str, note: &str, mut state: impl FnMut(&mut Ui)) {
    let wide = wide(ui);
    let node = Node::row().w(Size::Grow).gap(S[3]);
    ui.row(if wide { node.pad_y(S[2]) } else { node.align(Align::Center).min_h(*kit::ROW_LIST) }, |ui| {
        if wide { ui.row(Node::row().w_px(STATE), |ui| state(ui)); }
        ui.column(Node::column().w(Size::Grow).padding(if wide { Edges::ZERO.t(4.4) } else { Edges::ZERO.t(S[1]).b(S[1]) }), |ui| {
            ui.label(label, BODY.line_height(19.25).grow().wrap());
            ui.label(note, META.grow().wrap());
        });
        if !wide { state(ui); }
    });
}

/// A square switch with its word.
fn on_off(ui: &mut Ui, name: &str, on: bool) -> bool {
    let wide = wide(ui);
    let press = ui.pressable("on-off", kit::FIT.h_px(*CTL).gap(S[3]).align(Align::Center), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
        let word = |ui: &mut Ui| { ui.label(if on { "On" } else { "Off" }, SMALL.weight(700).w_px(24.0).align(if wide { pxui::TextAlign::Start } else { pxui::TextAlign::End })); };
        if !wide { word(ui); }
        let knob = ui.node("switch", Node::DEFAULT.w_px(28.0).h_px(16.0));
        ui.canvas(&knob, move |paint, rect| {
            paint.fill(rect, Fill::new(kit::ink(TEXT)));
            if !on { paint.fill(Rect::new(rect.x + 2.0, rect.y + 2.0, rect.w - 4.0, rect.h - 4.0), Fill::new(kit::ink(kit::BG))); }
            let x = if on { rect.x + rect.w - 13.0 } else { rect.x + 3.0 };
            paint.fill(Rect::new(x, rect.y + 3.0, 10.0, rect.h - 6.0), Fill::new(kit::ink(if on { kit::BG } else { TEXT })));
        });
        if wide { word(ui); }
    });
    ui.set_role(&press.handle, Role::Toggle, if on { pxui::A11yStates::CHECKABLE.with(pxui::A11yStates::CHECKED) } else { pxui::A11yStates::CHECKABLE });
    ui.a11y_name(&press.handle, name);
    press.clicked
}

/// When a trigger fires, in words.
fn when(wake: &Wake) -> String {
    let spec = &wake.spec;
    let project = (!spec.project_key.is_empty()).then(|| project_label(&spec.project_key));
    let build = project.map_or_else(|| "a build".to_owned(), |name| {
        format!("{} {name} build", if name.starts_with(['a', 'e', 'i', 'o', 'u', 'A', 'E', 'I', 'O', 'U']) { "an" } else { "a" })
    });
    let timed = |word: &str| if spec.time.is_empty() { word.to_owned() } else { format!("{word} {}", spec.time) };
    match wake.kind.as_ref() {
        "build_finished" => format!("when {build} ends"),
        "build_needs_you" => format!("when {build} needs you"),
        "daily" if spec.time.is_empty() || spec.tz.is_empty() => timed("daily"),
        "daily" => format!("{} {}", timed("daily"), spec.tz),
        "once" => timed("once"),
        _ => {
            let target = if spec.repo.is_empty() { project.unwrap_or("CI") } else { &spec.repo };
            let branch = if spec.branch.is_empty() { String::new() } else { format!(" {}", spec.branch) };
            format!("when {target}{branch} turns red")
        }
    }
}

#[cfg(test)]
#[test]
fn crew_triggers_and_servers_read_like_the_web() {
    let wake = |kind: &str, project: &str, time: &str| Wake {
        kind: kind.into(), spec: app_core::readers::crew::WakeSchedule { project_key: project.into(), time: time.into(), ..Default::default() }, ..Default::default()
    };
    assert_eq!(when(&wake("build_finished", "github.com/acme/artifacts", "")), "when an artifacts build ends");
    assert_eq!(when(&wake("daily", "", "08:30")), "daily 08:30");
    assert_eq!(when(&wake("ci", "", "")), "when CI turns red");
    assert_eq!(server_name("https://mcp.example.com/linear"), "Example");
    assert_eq!(server_name("https://api.githubcopilot.com/mcp"), "GitHub");
}
