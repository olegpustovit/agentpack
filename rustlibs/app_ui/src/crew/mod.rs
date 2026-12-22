pub mod dispatch;
mod wakes;
mod connections;
mod context;
pub mod face;

use crate::Route;
use app_core::client::Error;
use app_core::readers::crew::{Wake, WakeDraft, WakeRun};
use app_core::readers::system_panes::Connection;
use app_core::readers::project::Target;
use app_core::store::Store;
use pxui::ui::{Keyframe, Node, Segment, Size, key_of};
use pxui::{
    AreaCallbacks, Button, Dropdown, Fill, Keyframes, Label, Repeat, Rgba, Segmented, TextArea,
    TextField, Ui,
};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::crew_fixture;

#[derive(Default)]
pub struct Crew {
    available: Option<bool>,
    pub agents: Vec<Agent>,
    pub threads: Vec<Thread>,
    thread_search: String,
    thread_matches: Vec<usize>,
    receipt_editor: context::FactEditor,
    draft: Option<Draft>,
    drafted_for: Option<Box<str>>,
    action: Option<Action>,
    recipient: Option<(Box<str>, Box<str>)>,
    addressing: dispatch::Addressing,
    harness_pending: Option<Box<str>>,
    harness_failure: Option<(Box<str>, &'static str, Error)>,
    new_members: Option<Vec<Box<str>>>,
    retire: Option<Box<str>>,
    pub wakes: Option<Vec<Wake>>,
    wake_draft: Option<WakeDraft>,
    delete_wake: Option<(Box<str>, u64)>,
    delete_thread: Option<Box<str>>,
    thread_menu: Option<(Box<str>, pxui::Point)>,
    deleting: Option<(usize, Thread)>,
    delete_failed: Option<Box<str>>,
    unavailable_thread: Option<(Box<str>, &'static str)>,
    running_wake: Option<(Box<str>, f64)>,
    retry_wake: Option<WakeRun>,
    pub connections: Option<Result<Vec<Connection>, Error>>,
    connector_change: Option<(Box<str>, Vec<Box<str>>)>,
}

#[derive(Default)]
pub struct Agent {
    pub id: Box<str>,
    pub rev: u64,
    pub name: Box<str>,
    pub seed: i64,
    pub job: Box<str>,
    pub instructions: Box<str>,
    pub builds: Builds,
    pub builds_max: Option<u32>,
    pub harness: Box<str>,
    pub model: Box<str>,
    pub workspace: Option<Target>,
    pub connectors: Vec<Box<str>>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Builds {
    Never,
    #[default]
    Ask,
    Auto,
}

#[derive(Default)]
pub struct Thread {
    pub id: Box<str>,
    pub title: Box<str>,
    pub last_message: Box<str>,
    pub members: Vec<Box<str>>,
    pub needs_you: bool,
    pub working: bool,
    pub working_agent: Box<str>,
    pub working_since: Option<f64>,
    pub activity: Option<TurnActivity>,
    pub context: Option<Context>,
    pub builds: Vec<dispatch::BuildOrigin>,
    pub updated_at: Box<str>,
    pub harness: Box<str>,
    pub rev: u64,
}

#[derive(Default)]
pub struct TurnActivity {
    pub id: Box<str>,
    pub agent: Box<str>,
    pub elapsed: Option<f64>,
    pub done: bool,
    pub step: Option<Box<str>>,
    pub observed: Option<f64>,
}

impl TurnActivity {
    pub(crate) fn started_at(&self) -> Option<f64> {
        Some(self.observed? - self.elapsed?)
    }
}

#[derive(Default)]
pub struct Context {
    pub key: Box<str>,
    pub instructions: Option<Box<str>>,
    pub summary: Option<Box<str>>,
    pub context_size: Option<Box<str>>,
    pub harness: Option<Box<str>>,
    pub harness_reason: Option<Box<str>>,
    pub model: Option<Box<str>>,
    pub turn_session: Option<Box<str>>,
    pub source_node: Option<Box<str>>,
    pub detail: app_core::readers::system_panes::ReceiptDetail,
    pub facts: Vec<ReceiptFact>,
    pub receipt_error: Option<Error>,
}

pub struct ReceiptFact {
    pub recorded_id: Box<str>,
    pub live_id: Box<str>,
    pub text: Box<str>,
    pub scope: Box<str>,
}

#[derive(Clone, Default)]
pub struct Draft {
    pub id: Option<Box<str>>,
    pub rev: u64,
    pub name: String,
    pub job: String,
    pub instructions: String,
    pub builds: Builds,
    pub builds_max: String,
    pub harness: Box<str>,
    pub model: String,
}

pub enum Action {
    SaveAgent(Draft),
    RetireAgent(Box<str>),
    SaveWake(WakeDraft),
    DeleteWake(Box<str>, u64),
    DeleteThread(Box<str>),
    CheckThreadDeletion(Box<str>),
    RunWake(WakeRun),
    ChangeConnectors { agent: Box<str>, rev: u64, ids: Vec<Box<str>> },
    ReadConnections,
    ReadThread,
    ChangeReceiptFact(Box<str>, crate::settings::MemoryChange),
    ThreadHarness {
        thread: Box<str>,
        rev: u64,
        harness: &'static str,
    },
}

const HARNESSES: [&str; 8] = [
    "", "claude", "codex", "cursor", "opencode", "omp", "grok", "agy",
];
const HARNESS_CHOICES: [Segment<'static>; 8] = [
    Segment::new("Auto"),
    Segment::new("Claude Code"),
    Segment::new("Codex"),
    Segment::new("Cursor"),
    Segment::new("OpenCode"),
    Segment::new("Oh My Pi"),
    Segment::new("Grok"),
    Segment::new("Antigravity"),
];

impl Crew {
    pub fn replace(&mut self, agents: Vec<Agent>, mut threads: Vec<Thread>) {
        for prior in self.threads.iter_mut().filter(|row| row.working || row.context.is_some() || row.activity.is_some()) {
            if let Some(row) = threads.iter_mut().find(|row| row.id == prior.id) {
                if row.working && prior.working_agent == row.working_agent {
                    row.working_since = prior.working_since;
                }
                if row.context.is_none() {
                    row.context = prior.context.take();
                }
                row.activity = prior.activity.take();
            }
        }
        threads.sort_by_key(|row| (!row.needs_you, !row.working));
        self.available = Some(true);
        self.agents = agents;
        if let Some((index, prior)) = &mut self.deleting {
            if let Some(current) = threads.iter().position(|row| row.id == prior.id) {
                *index = current;
                *prior = threads.remove(current);
            }
        }
        self.threads = threads;
        self.filter_threads();
        if let Some(members) = &mut self.new_members {
            members.retain(|id| self.agents.iter().any(|agent| agent.id == *id));
        }
    }

    pub fn unavailable(&mut self) {
        *self = Self::default();
        self.available = Some(false);
    }

    pub fn available(&self) -> bool {
        self.available == Some(true)
    }

    pub(crate) fn denied(&self) -> bool {
        self.available == Some(false)
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    pub(crate) fn confirmation(&self) -> Option<(&'static str, &'static str)> {
        if self.delete_wake.is_some() {
            Some((
                "Delete this wake?",
                "Its schedule stops. Earlier runs stay in the thread.",
            ))
        } else if self.delete_thread.is_some() {
            Some(("Delete this thread?", "Running replies stop and the thread leaves your list."))
        } else if self.retire.is_some() {
            Some((
                "Retire this Crew agent?",
                "Its history stays available. It can no longer join turns or run wakes.",
            ))
        } else {
            None
        }
    }

    pub(crate) fn confirm(&mut self, confirmed: bool) {
        if let Some((id, rev)) = self.delete_wake.take() {
            if confirmed {
                self.action = Some(Action::DeleteWake(id, rev));
            }
        } else if let Some(id) = self.delete_thread.take() {
            if confirmed {
                self.action = Some(Action::DeleteThread(id));
            }
        } else if let Some(id) = self.retire.take().filter(|_| confirmed) {
            self.action = Some(Action::RetireAgent(id));
        }
    }

    pub fn thread_unavailable(&self, id: &str) -> Option<&'static str> {
        self.unavailable_thread.as_ref().filter(|(thread, _)| thread.as_ref() == id).map(|(_, label)| *label)
    }

    pub fn thread_read_failed(&mut self, id: Box<str>, label: &'static str) {
        self.unavailable_thread = Some((id, label));
    }

    pub fn thread_read_ready(&mut self, id: &str) {
        if self.thread_unavailable(id).is_some() {
            self.unavailable_thread = None;
        }
    }

    pub fn begin_delete_thread(&mut self, id: &str) -> bool {
        if self.deleting.is_some() {
            return false;
        }
        let Some(index) = self.threads.iter().position(|row| row.id.as_ref() == id) else {
            return false;
        };
        self.delete_failed = None;
        self.deleting = Some((index, self.threads.remove(index)));
        self.filter_threads();
        true
    }

    pub fn finish_delete_thread(&mut self, id: &str, result: Result<(), &app_core::client::Error>) {
        if self.deleting.as_ref().is_some_and(|(_, row)| row.id.as_ref() == id) {
            let (index, row) = self.deleting.take().unwrap();
            if let Err(error) = result {
                if error.kind != app_core::client::ErrorKind::ReviewRequired {
                    self.delete_failed = Some(row.id.clone());
                }
                self.threads.insert(index.min(self.threads.len()), row);
                self.filter_threads();
            }
        }
    }

    pub fn saved(&mut self, agent: Agent) {
        if let Some(draft) = self
            .draft
            .as_mut()
            .filter(|row| row.id.as_ref() == Some(&agent.id))
        {
            draft.rev = agent.rev;
        }
        if let Some(row) = self.agents.iter_mut().find(|row| row.id == agent.id) {
            *row = agent;
        } else {
            self.agents.push(agent);
        }
        self.filter_threads();
    }

    pub(crate) fn reset_new_thread(&mut self) {
        self.new_members = None;
    }

    pub fn new_members(&self, with: Option<&str>) -> &[Box<str>] {
        if let Some(members) = &self.new_members {
            return members;
        }
        with.and_then(|id| self.agents.iter().find(|row| row.id.as_ref() == id))
            .or(self.agents.first())
            .map_or(&[], |row| std::slice::from_ref(&row.id))
    }

    pub fn recipient(&self, thread: &str) -> Option<&str> {
        let (target, agent) = self.recipient.as_ref()?;
        (target.as_ref() == thread
            && self
                .threads
                .iter()
                .any(|row| row.id.as_ref() == thread && row.members.contains(agent)))
        .then_some(agent.as_ref())
    }

    pub fn harness_failed(&mut self, thread: Box<str>, harness: &'static str, error: Error) {
        self.harness_pending = None;
        self.harness_failure = Some((thread, harness, error));
    }

    pub fn finish_harness(&mut self, thread: &str, update: Option<(Box<str>, u64)>) {
        if self.harness_pending.as_deref() == Some(thread) {
            self.harness_pending = None;
        }
        if let Some((harness, rev)) = update {
            if let Some(row) = self
                .threads
                .iter_mut()
                .find(|row| row.id.as_ref() == thread && row.rev <= rev)
            {
                row.harness = harness;
                row.rev = rev;
            }
        }
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_thread_menu(&mut self) {
        if let Some(thread) = self.threads.first() {
            self.thread_menu = Some((thread.id.clone(), pxui::Point::new(120.0, 100.0)));
        }
    }

    fn filter_threads(&mut self) {
        self.thread_matches.clear();
        let query = self.thread_search.trim().to_lowercase();
        if query.is_empty() {
            return;
        }
        let mut text = String::new();
        self.thread_matches.extend(self.threads.iter().enumerate().filter_map(|(index, row)| {
            text.clear();
            text.push_str(row.title());
            for id in &row.members {
                text.push(' ');
                text.push_str(agent_name(&self.agents, id));
            }
            text.push(' ');
            text.push_str(&row.last_message);
            text.to_lowercase().contains(&query).then_some(index)
        }));
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_thread_search(&mut self, search: &str) {
        self.thread_search.clear();
        self.thread_search.push_str(search);
        self.filter_threads();
    }

    pub(crate) fn draw_threads(&mut self, ui: &mut Ui) -> Option<Route> {
        let mut next = None;
        let mut open = None;
        if ui
            .button("create-thread", "New thread", &Button::DEFAULT)
            .clicked
        {
            next = Some(Route::NewThread { with: None });
        }
        if let Some(text) = ui.search_field(
            "thread-search", &self.thread_search, &pxui::SearchField::DEFAULT.name("Find a thread").placeholder("Title, agent, words"),
        ).changed {
            self.thread_search.clear();
            self.thread_search.push_str(text);
            self.filter_threads();
        }
        let filtered = !self.thread_search.trim().is_empty();
        let count = if filtered { self.thread_matches.len() } else { self.threads.len() };
        if filtered && count == 0 {
            ui.label("No thread matches.", Label::BODY);
        }
        let row = |index| &self.threads[if filtered { self.thread_matches[index] } else { index }];
        ui.list(
            "crew-threads",
            count,
            48.0,
            &|index| pxui::ui::key_of(0, &row(index).id),
            |ui, index| {
                let thread = row(index);
                ui.column(Node::column().w(Size::Grow).gap(4.0), |ui| {
                    ui.row(Node::row().gap(4.0), |ui| {
                        let title = ui.button("open-thread", thread.title(), &Button::DEFAULT);
                        if title.clicked {
                            next = Some(Route::Thread { id: thread.id.clone(), context: None });
                        }
                        let more = ui.button("thread-actions", "More", &Button::DEFAULT);
                        if more.clicked || title.secondary {
                            let handle = if more.clicked { more.handle } else { title.handle };
                            let (x, y) = ui.signal(&handle).press_point;
                            open = Some((thread.id.clone(), pxui::Point::new(x as f32, y as f32)));
                        }
                    });
                    ui.row(Node::row().gap(6.0), |ui| {
                        for (index, member) in thread.members.iter().take(3).enumerate() {
                            face(ui, &self.agents, member, index == 0 && thread.working);
                            ui.label(agent_name(&self.agents, member), Label::CAPTION);
                        }
                        if thread.needs_you {
                            ui.label("Needs you", Label::CAPTION);
                        } else if thread.working {
                            ui.label("Working", Label::CAPTION);
                        }
                    });
                });
            },
        );
        if let Some(menu) = open {
            self.thread_menu = Some(menu);
        }
        next.or_else(|| self.draw_thread_menu(ui))
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, store: &Store, route: &Route) -> Option<Route> {
        let mut next = None;
        if let Route::Thread { id, context } = route {
            ui.column(Node::column().w(Size::Grow).pad_x(16.0).gap(8.0), |ui| {
                next = self.draw_thread(ui, store, id, context.as_deref());
            });
            return next;
        }
        ui.scroll_view(
            "crew-pane",
            Node::column()
                .w(Size::Grow)
                .h(Size::Grow)
                .pad(24.0)
                .gap(12.0),
            |ui| match route {
                Route::Agents => {
                    ui.label("Agents", Label::TITLE);
                    if self.threads.is_empty() {
                        ui.label("No threads yet", Label::BODY);
                    }
                }
                Route::NewThread { with } => {
                    ui.label("New thread", Label::TITLE);
                    if self.agents.is_empty() {
                        ui.label("Create a Crew agent to start a thread", Label::BODY);
                        return;
                    }
                    let members = self.new_members(with.as_deref());
                    if let Some(lead) = members.first() {
                        ui.label_fmt(
                            format_args!("First reply from {}", agent_name(&self.agents, lead)),
                            Label::BODY,
                        );
                    } else {
                        ui.label("Choose an agent to start", Label::BODY);
                    }
                    let mut picked = None;
                    ui.row(Node::row().gap(8.0).wrap(), |ui| {
                        for agent in &self.agents {
                            if ui
                                .button(
                                    key_of(0, &agent.id),
                                    &agent.name,
                                    &Button::DEFAULT.selected(members.contains(&agent.id)),
                                )
                                .clicked
                            {
                                picked = Some(&agent.id);
                            }
                        }
                    });
                    if let Some(id) = picked {
                        let mut members = self
                            .new_members
                            .take()
                            .unwrap_or_else(|| self.new_members(with.as_deref()).to_vec());
                        if let Some(index) = members.iter().position(|row| row == id) {
                            members.remove(index);
                        } else {
                            members.push(id.clone());
                        }
                        self.new_members = Some(members);
                        ui.repaint_after(0.0);
                    }
                }
                Route::Crew { saved } => next = self.draw_agents(ui, saved.as_deref()),
                Route::CrewAgent { id, .. } => next = self.draw_agent(ui, id),
                Route::CrewEdit { id } => next = self.draw_editor(ui, id),
                _ => {}
            },
        );
        next
    }

    fn draw_agents(&self, ui: &mut Ui, saved: Option<&str>) -> Option<Route> {
        let mut next = None;
        ui.label("Crew", Label::TITLE);
        if ui
            .button("create-agent", "New agent", &Button::DEFAULT)
            .clicked
        {
            next = Some(Route::CrewEdit { id: "new".into() });
        }
        if self.agents.is_empty() {
            ui.label("No agents yet", Label::BODY);
        }
        for agent in &self.agents {
            ui.id(pxui::ui::key_of(0, &agent.id), |ui| {
                ui.row(Node::row().gap(12.0), |ui| {
                    face(ui, &self.agents, &agent.id, false);
                    if ui
                        .button("open-agent", &agent.name, &Button::DEFAULT.selected(saved == Some(agent.id.as_ref())))
                        .clicked
                    {
                        next = Some(Route::CrewAgent { id: agent.id.clone(), oauth_login: None });
                    }
                    ui.label(&agent.job, Label::BODY);
                });
            });
        }
        next
    }

    fn draw_agent(&mut self, ui: &mut Ui, id: &str) -> Option<Route> {
        let Some(agent) = self.agents.iter().find(|row| row.id.as_ref() == id) else {
            ui.label("Agent is unavailable", Label::TITLE);
            return None;
        };
        ui.label(&agent.name, Label::TITLE);
        ui.label(&agent.job, Label::BODY);
        if !agent.instructions.is_empty() {
            ui.label(&agent.instructions, Label::BODY.wrap().grow());
        }
        if ui.button("edit-agent", "Edit", &Button::DEFAULT).clicked {
            return Some(Route::CrewEdit { id: agent.id.clone() });
        }
        if let Some(workspace) = &agent.workspace {
            if ui.button("agent-packages", "Packages", &Button::DEFAULT).clicked {
                return Some(Route::Project {
                    machine: workspace.machine.clone(), folder: workspace.directory.clone(),
                    install: false, find: Some("".into()),
                });
            }
        }
        if let Some(route) = self.draw_connections(ui, id) {
            return Some(route);
        }
        self.draw_wakes(ui, id);
        None
    }

    fn draw_thread(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        id: &str,
        context: Option<&str>,
    ) -> Option<Route> {
        let Some(thread_index) = self.threads.iter().position(|row| row.id.as_ref() == id) else {
            ui.label("Thread is unavailable", Label::TITLE);
            return None;
        };
        let working = &mut self.threads[thread_index];
        if working.working {
            working.working_since.get_or_insert_with(|| ui.now());
        } else {
            working.working_since = None;
        }
        if let Some(activity) = &mut working.activity {
            activity.observed.get_or_insert_with(|| ui.now());
        }
        let thread = &self.threads[thread_index];
        let unavailable = self.thread_unavailable(id);
        ui.row(Node::row().gap(8.0).wrap(), |ui| {
            ui.label(thread.title(), Label::TITLE.grow());
            if unavailable.is_some() {
                return;
            }
            if self.delete_failed.as_deref() == Some(id) {
                if ui.button("retry-delete-thread", "Check thread deletion", &Button::DEFAULT).clicked {
                    self.action = Some(Action::CheckThreadDeletion(thread.id.clone()));
                }
            } else if ui.button("delete-thread", "Delete thread…", &Button::DEFAULT.disabled(self.deleting.is_some())).clicked {
                self.delete_thread = Some(thread.id.clone());
            }
        });
        if let Some(label) = unavailable {
            ui.row(Node::row().gap(8.0), |ui| {
                ui.label(label, Label::CAPTION);
                if label != "Needs update" && ui.button("retry-thread", "Retry connection", &Button::DEFAULT).clicked {
                    self.action = Some(Action::ReadThread);
                }
            });
        }
        let activity = thread.activity.as_ref();
        let done = activity.filter(|turn| turn.done && !thread.working && !thread.needs_you && unavailable.is_none());
        if let Some(turn) = done {
            let age = turn.elapsed.unwrap_or(0.0) + ui.now() - turn.observed.unwrap_or(ui.now());
            if age < 2.4 {
                ui.row(Node::row().gap(8.0), |ui| {
                    face(ui, &self.agents, &turn.agent, false);
                    ui.label_fmt(format_args!("{} · Done", agent_name(&self.agents, &turn.agent)), Label::BODY.bold());
                });
                ui.repaint_after(2.4 - age);
            }
        }
        if let Some(since) = thread.working_since.filter(|_| !thread.needs_you && unavailable.is_none()) {
            let running = activity.filter(|turn| !turn.done);
            let since = running.and_then(TurnActivity::started_at).unwrap_or(since);
            let step = running.and_then(|turn| turn.step.as_deref()).unwrap_or("Thinking");
            let agent = if thread.working_agent.is_empty() {
                thread.members.first().map_or("", Box::as_ref)
            } else {
                &thread.working_agent
            };
            ui.row(Node::row().gap(8.0), |ui| {
                face(ui, &self.agents, agent, true);
                ui.label(agent_name(&self.agents, agent), Label::CAPTION);
                crate::chat::working_detail(ui, since, step);
            });
        }
        let target = self.recipient(id);
        let mut recipient = None;
        ui.row(Node::row().gap(6.0).wrap(), |ui| {
            if ui
                .button(
                    "everyone",
                    "Everyone",
                    &Button::DEFAULT.selected(target.is_none()).disabled(unavailable.is_some()),
                )
                .clicked
            {
                recipient = Some(None);
            }
            for (index, member) in thread.members.iter().enumerate() {
                face(ui, &self.agents, member, index == 0 && thread.working);
                let selected = target == Some(member.as_ref());
                if ui
                    .button(
                        key_of(0, member),
                        agent_name(&self.agents, member),
                        &Button::DEFAULT.selected(selected).disabled(unavailable.is_some()),
                    )
                    .clicked
                {
                    recipient = Some(Some((thread.id.clone(), member.clone())));
                }
            }
        });
        if let Some(recipient) = recipient {
            self.recipient = recipient;
        }
        if unavailable.is_none() {
            let addressing = &self.addressing;
            let chosen = (addressing.thread.as_ref() == id)
                .then(|| addressing.member.and_then(|index| self.agents.get(index)))
                .flatten()
                .map(|agent| agent.id.as_ref())
                .or_else(|| self.recipient(id));
            ui.label_fmt(format_args!("To {}", chosen.map_or("Everyone", |agent| agent_name(&self.agents, agent))), Label::CAPTION);
            if addressing.thread.as_ref() == id {
                for agent in addressing.outside.iter().filter_map(|index| self.agents.get(*index)) {
                    ui.label_fmt(format_args!("{} isn't in this thread", agent.name), Label::CAPTION);
                }
            }
        }
        if thread.harness.is_empty() {
            if let Some(harness) = thread.context.as_ref().and_then(|receipt| receipt.harness.as_deref()) {
                ui.label_fmt(format_args!("Auto · {harness}"), Label::CAPTION);
            }
        }
        let pending = self.harness_pending.as_deref() == Some(id);
        let failure = self.harness_failure.as_ref().filter(|(thread, _, _)| thread.as_ref() == id);
        let needs_update = failure.is_some_and(|(_, _, error)| error.kind == app_core::client::ErrorKind::NeedsUpdate);
        if pending {
            ui.label("Changing coding agent…", Label::CAPTION);
        } else if !needs_update && unavailable.is_none() {
            let harness = ui.dropdown(
                "thread-harness",
                "Coding agent",
                &HARNESS_CHOICES,
                HARNESSES
                    .iter()
                    .position(|harness| *harness == thread.harness.as_ref()),
                &Dropdown::DEFAULT,
            );
            if let Some(pick) = harness.chosen.filter(|_| harness.response.changed) {
                self.harness_failure = None;
                self.harness_pending = Some(thread.id.clone());
                self.action = Some(Action::ThreadHarness {
                    thread: thread.id.clone(),
                    rev: thread.rev,
                    harness: HARNESSES[pick],
                });
            }
        }
        if let Some((_, requested, error)) = self.harness_failure.as_ref().filter(|(thread, _, _)| thread.as_ref() == id && unavailable.is_none()) {
            let requested = *requested;
            ui.row(Node::row().gap(8.0).wrap(), |ui| {
                ui.label(if needs_update { "Needs update" } else { "Couldn't change coding agent" }, Label::CAPTION);
                crate::shell::copy_trace(ui, error.trace.as_deref());
                if !needs_update && ui.button("retry-harness", "Retry coding agent change", &Button::DEFAULT).clicked {
                    self.harness_pending = Some(thread.id.clone());
                    self.action = Some(Action::ThreadHarness { thread: thread.id.clone(), rev: thread.rev, harness: requested });
                }
            });
            if self.harness_pending.as_deref() == Some(id) {
                self.harness_failure = None;
            }
        }
        let selected = thread
            .context
            .as_ref()
            .filter(|row| Some(row.key.as_ref()) == context);
        if let Some(selected) = selected {
            ui.label("Context", Label::TITLE);
            if let Some(action) = self.receipt_editor.draw_receipt(ui, selected, unavailable.is_none()) {
                self.action = Some(action);
            }
            if let Some(id) = &selected.turn_session {
                let node = store.sessions.iter().chain(&store.history)
                    .find(|row| row.id == *id)
                    .map(|session| &session.node_id)
                    .or(selected.source_node.as_ref());
                if let Some(machine) = node {
                    if ui.button("turn-source", "Open source chat", &Button::DEFAULT).clicked {
                        return Some(Route::Session {
                            machine: machine.clone(),
                            id: id.clone(),
                            filters: Default::default(),
                        });
                    }
                }
            }
        }
        if let Some(receipt) = &thread.context {
            let label = if selected.is_some() {
                "Close context"
            } else {
                "Context"
            };
            if ui.button("thread-context", label, &Button::DEFAULT).clicked {
                return Some(Route::Thread {
                    id: thread.id.clone(),
                    context: selected.is_none().then(|| receipt.key.clone()),
                });
            }
        }
        None
    }

    fn draw_editor(&mut self, ui: &mut Ui, id: &str) -> Option<Route> {
        if self.drafted_for.as_deref() != Some(id) {
            let agent = self.agents.iter().find(|agent| agent.id.as_ref() == id);
            if agent.is_none() && id != "new" {
                ui.label("Agent is unavailable", Label::TITLE);
                return None;
            }
            self.draft = Some(agent.map_or_else(
                || Draft {
                    builds_max: "1".into(),
                    ..Draft::default()
                },
                Draft::from,
            ));
            self.drafted_for = Some(id.into());
            self.wake_draft = None;
        }
        let draft = self.draft.as_mut().expect("editor draft");
        let creating = draft.id.is_none();
        ui.label(
            if creating { "New agent" } else { "Edit agent" },
            Label::TITLE,
        );
        ui.label("Name", Label::BODY);
        if let Some(value) = ui
            .text_field("agent-name", &draft.name, &TextField::DEFAULT.name("Name"))
            .changed
        {
            draft.name.clear();
            draft.name.push_str(value);
        }
        edit_area(ui, "agent-job", "Job", &mut draft.job);
        edit_area(
            ui,
            "agent-instructions",
            "Instructions",
            &mut draft.instructions,
        );
        let harness = ui.dropdown(
            "agent-harness",
            "Coding agent",
            &HARNESS_CHOICES,
            HARNESSES
                .iter()
                .position(|harness| *harness == draft.harness.as_ref()),
            &Dropdown::DEFAULT,
        );
        if let Some(pick) = harness.chosen.filter(|_| harness.response.changed) {
            draft.harness = HARNESSES[pick].into();
        }
        edit_field(ui, "agent-model", "Model", &mut draft.model);
        let options = [
            Segment::new("Never"),
            Segment::new("Ask first"),
            Segment::new("Auto"),
        ];
        const BUILDS: [Builds; 3] = [Builds::Never, Builds::Ask, Builds::Auto];
        let selected = BUILDS.iter().position(|policy| *policy == draft.builds);
        if let Some(pick) = ui
            .segmented(
                "agent-builds",
                &options,
                selected,
                &Segmented::DEFAULT.name("Builds"),
            )
            .chosen
        {
            draft.builds = BUILDS[pick];
        }
        edit_field(
            ui,
            "agent-builds-max",
            "Maximum builds",
            &mut draft.builds_max,
        );
        if !creating && draft.builds_max.trim().parse::<u32>().is_err() {
            ui.label("Enter a whole number of builds", Label::CAPTION);
        }
        if ui
            .button(
                "save-agent",
                if creating { "Create" } else { "Save" },
                &Button::DEFAULT.disabled(!draft.valid()),
            )
            .clicked
        {
            self.action = Some(Action::SaveAgent(draft.clone()));
        }
        if !creating {
            let agent = self.agents.iter().find(|row| row.id.as_ref() == id);
            if let Some(workspace) = agent.and_then(|row| row.workspace.as_ref()) {
                if ui
                    .button("agent-packages", "Packages", &Button::DEFAULT)
                    .clicked
                {
                    return Some(Route::Project {
                        machine: workspace.machine.clone(),
                        folder: workspace.directory.clone(),
                        install: false,
                        find: Some("".into()),
                    });
                }
            }
            if ui
                .button("retire-agent", "Retire agent…", &Button::DEFAULT)
                .clicked
            {
                self.retire = Some(id.into());
            }
            if let Some(route) = self.draw_connections(ui, id) {
                return Some(route);
            }
            self.draw_wakes(ui, id);
        }
        if ui
            .button("cancel-agent", "Cancel", &Button::DEFAULT)
            .clicked
        {
            self.draft = None;
            self.drafted_for = None;
            return Some(if creating {
                Route::Crew { saved: None }
            } else {
                Route::CrewAgent { id: id.into(), oauth_login: None }
            });
        }
        None
    }
}

fn face(ui: &mut Ui, agents: &[Agent], id: &str, working: bool) {
    let Some(agent) = agents.iter().find(|row| row.id.as_ref() == id) else {
        return;
    };
    const COLORS: [Rgba; 4] = [
        Rgba::rgb(231, 173, 142),
        Rgba::rgb(157, 188, 229),
        Rgba::rgb(198, 173, 224),
        Rgba::rgb(219, 194, 139),
    ];
    let tone = COLORS[agent.seed.rem_euclid(COLORS.len() as i64) as usize];
    let node = ui.view_of(key_of(1 + i64::from(working), id), &agent.seed, |ui| {
        let face = ui.node("face", Node::DEFAULT.w_px(22.0).h_px(22.0));
        ui.canvas(&face, move |paint, rect| {
            let x = rect.x + rect.w * 0.5;
            let y = rect.y + rect.h * 0.5;
            let ink = Some(Fill::new(Rgba::rgb(42, 33, 39)));
            paint.circle((x, y), 10.0, Some(Fill::new(tone)), None);
            paint.circle((x - 3.5, y - 1.0), 1.3, ink, None);
            paint.circle((x + 3.5, y - 1.0), 1.3, ink, None);
            paint.circle((x, y + 3.8), if working { 1.5 } else { 0.9 }, ink, None);
        });
    });
    if working && !ui.tokens().reduced_motion {
        ui.animate_keys(
            &node,
            &[
                Keyframe::scale(0.0, 1.0, 1.0),
                Keyframe::scale(0.7, 0.91, 0.95),
            ],
            &Keyframes::DEFAULT.repeat(Repeat::Forever).autoreverse(),
        );
    }
}

pub fn agent_name<'a>(agents: &'a [Agent], id: &'a str) -> &'a str {
    agents
        .iter()
        .find(|agent| agent.id.as_ref() == id)
        .map_or(id, |agent| agent.name.as_ref())
}

impl Thread {
    fn title(&self) -> &str {
        if self.title.is_empty() {
            "Untitled thread"
        } else {
            &self.title
        }
    }
}

impl Draft {
    fn valid(&self) -> bool {
        let name = self.name.trim();
        !self.job.trim().is_empty()
            && (self.id.is_none() || !name.is_empty())
            && name.chars().count() <= 18
            && self.model.trim().len() <= 512
            && !self.model.trim().chars().any(char::is_control)
            && self.builds_max.trim().parse::<u32>().is_ok()
    }
}

impl From<&Agent> for Draft {
    fn from(agent: &Agent) -> Self {
        Self {
            id: Some(agent.id.clone()),
            rev: agent.rev,
            name: agent.name.to_string(),
            job: agent.job.to_string(),
            instructions: agent.instructions.to_string(),
            builds: agent.builds,
            builds_max: agent.builds_max.unwrap_or(1).to_string(),
            harness: agent.harness.clone(),
            model: agent.model.to_string(),
        }
    }
}

fn edit_field(ui: &mut Ui, key: &'static str, label: &'static str, draft: &mut String) {
    ui.label(label, Label::BODY);
    if let Some(value) = ui
        .text_field(key, draft, &TextField::DEFAULT.name(label))
        .changed
    {
        draft.clear();
        draft.push_str(value);
    }
}

fn edit_area(ui: &mut Ui, key: &'static str, label: &'static str, draft: &mut String) {
    ui.label(label, Label::BODY);
    let style = TextArea::DEFAULT.wrap(true).name(label);
    let layout = Node::DEFAULT.w(Size::Grow).h_px(72.0);
    if let Some(value) = ui
        .text_area(key, draft, layout, &style, &AreaCallbacks::DEFAULT)
        .changed
    {
        draft.clear();
        draft.push_str(value);
    }
}
