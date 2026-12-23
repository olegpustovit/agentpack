//! Crew agents, their threads, memory and triggers: the state behind every Agents screen. Each screen draws in its own file.
pub mod dispatch;
pub mod face;
mod agent;
pub mod builder;
mod context;
pub(crate) mod field;
mod list;
pub(crate) mod pick;
mod thread;
mod wakes;

use crate::settings::Panes;
use crate::Route;
use app_core::client::Error;
use app_core::readers::crew::{AgentProject, Traits, Wake, WakeDraft, WakeRun};
use app_core::readers::system_panes::Connection;
use app_core::readers::project::Target;
use app_core::store::Store;
use face::Look;
use pxui::{Label, Ui};

pub use thread::{Ask, AskKind, Body, Post, PostKind, Saved, CHARTER};

#[cfg(any(test, feature = "fixtures"))]
mod fixtures;
#[cfg(any(test, feature = "fixtures"))]
pub use fixtures::crew_fixture;

#[derive(Default)]
pub struct Crew {
    motion: crate::motion::Rows,
    /// How many times the thread list was shown.
    pub(crate) shown: u64,
    available: Option<bool>,
    pub agents: Vec<Agent>,
    /// Retired agents: they keep their name and face in what they wrote.
    retired: Vec<Agent>,
    pub threads: Vec<Thread>,
    /// The words in the column's Find field; `None` while it is closed.
    pub(crate) find: Option<Box<str>>,
    thread_matches: Vec<usize>,
    draft: Option<Draft>,
    drafted_for: Option<Box<str>>,
    action: Option<Action>,
    recipient: Option<(Box<str>, Box<str>)>,
    addressing: dispatch::Addressing,
    harness_pending: Option<Box<str>>,

    new_members: Option<Vec<Box<str>>>,
    confirming: Option<Confirming>,
    pub wakes: Option<Vec<Wake>>,
    wake_draft: Option<WakeDraft>,
    menu: Option<(list::MenuOf, pxui::Point)>,
    deleting: Option<(usize, Thread)>,
    delete_failed: Option<Box<str>>,
    unavailable_thread: Option<(Box<str>, &'static str)>,
    running_wake: Option<(Box<str>, f64)>,
    retry_wake: Option<WakeRun>,
    pub connections: Option<Result<Vec<Connection>, Error>>,
    connector_change: Option<(Box<str>, Vec<Box<str>>)>,
    /// The coding agents a thread can be told to use, once read.
    pub harnesses: Option<Vec<Box<str>>>,
    harnesses_asked: bool,
    pick: pick::Open,
    /// Where something drawn inside a thread's log leads.
    next: Option<Route>,
    head_menu: Option<(thread::HeadMenu, pxui::Rect)>,
    /// The rows of the log that are open.
    expanded: Vec<u64>,
    /// The notice whose Continue was pressed.
    continued: Option<u64>,
    /// The latest reply: its agent and row.
    pub latest: Option<(Box<str>, u64)>,
    /// The answer being written, for the request it is for.
    reply: (u64, String),
    /// Start was pressed on an unfinished new thread.
    tried: bool,
    first_to: Option<Box<str>>,
    /// The @ word being written in a new thread's first message.
    tag: field::Tag,
    /// Writes a time as the web does ("12:04 AM"); the host knows the time zone.
    pub clock: Clock,
}

pub struct Clock(pub fn(u64) -> app_core::text::Text);

impl Default for Clock {
    fn default() -> Self { Self(|_| Default::default()) }
}

/// What an open confirmation removes.
enum Confirming {
    Thread(Box<str>),
    Wake(Box<str>, u64),
    Agent(Box<str>),
}

#[derive(Default)]
pub struct Agent {
    pub id: Box<str>,
    pub rev: u64,
    pub name: Box<str>,
    pub seed: i64,
    pub traits: Traits,
    /// The character `seed` and `traits` draw; `Crew::replace` and `saved` fill it.
    pub look: Look,
    pub job: Box<str>,
    pub instructions: Box<str>,
    pub handles: Vec<Box<str>>,
    pub hands_off: Box<str>,
    pub done_when: Box<str>,
    pub builds: Builds,
    pub builds_max: Option<u32>,
    pub projects: Vec<AgentProject>,
    pub exclude_projects: Vec<Box<str>>,
    pub exclude_machines: Vec<Box<str>>,
    pub harness: Box<str>,
    pub model: Box<str>,
    pub workspace: Option<Target>,
    pub connectors: Vec<Box<str>>,
    pub retired: bool,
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
    /// Who wrote it: an agent, or the person when empty.
    pub last_author: Option<Box<str>>,
    pub lead: Box<str>,
    pub members: Vec<Box<str>>,
    pub needs_you: bool,
    pub working: bool,
    pub working_agent: Box<str>,
    pub asking_agent: Box<str>,
    pub working_builds: u32,
    /// How the latest turn ended when it did not end well: "failed" or "interrupted".
    pub last_turn: Box<str>,
    /// The members that have replied, in the thread's order.
    pub replied: Vec<Box<str>>,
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
    /// The message its turn answered.
    pub sent: Option<Box<str>>,
    pub instructions: Option<Box<str>>,
    pub summary: Option<Box<str>>,
    /// Tokens used and the size of the window.
    pub usage: Option<(u64, u64)>,
    pub harness: Option<Box<str>>,
    pub harness_reason: Option<Box<str>>,
    pub turn_session: Option<Box<str>>,
    pub source_node: Option<Box<str>>,
    pub detail: app_core::readers::system_panes::ReceiptDetail,
    pub receipt_error: Option<Error>,
}

/// An agent being made or edited.
#[derive(Clone, Default)]
pub struct Draft {
    pub id: Option<Box<str>>,
    pub rev: u64,
    pub name: String,
    pub seed: i64,
    pub traits: Traits,
    pub job: String,
    pub instructions: String,
    /// One per line.
    pub handles: String,
    pub hands_off: String,
    pub done_when: String,
    pub builds: Builds,
    pub builds_max: u32,
    pub projects: Vec<AgentProject>,
    pub exclude_projects: Vec<Box<str>>,
    pub exclude_machines: Vec<Box<str>>,
    look: Look,
    /// A look's key, and the body and eyes that name it best.
    nearest: (u64, usize, usize),
    /// Saving was tried, so empty fields say what they need.
    tried: bool,
    /// More is open.
    more: bool,
}

/// The id of a thread the gateway has not made yet.
pub const STARTING: &str = "starting";

pub enum Action {
    SaveAgent(Draft),
    RetireAgent(Box<str>),
    SaveWake(WakeDraft),
    DeleteWake(Box<str>, u64),
    DeleteThread(Box<str>),
    CheckThreadDeletion(Box<str>),
    StopThread(Box<str>),
    ContinueThread(Box<str>),
    RunWake(WakeRun),
    ChangeConnectors { agent: Box<str>, rev: u64, ids: Vec<Box<str>> },
    ReadConnections,
    ReadHarnesses,
    ReadThread,
    ThreadHarness {
        thread: Box<str>,
        rev: u64,
        harness: &'static str,
    },
}

pub(crate) fn harness_name(id: &str) -> &str {
    match id {
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor" | "agent" => "Cursor CLI",
        "opencode" => "OpenCode",
        "omp" => "Oh My Pi",
        "grok" => "Grok",
        "agy" => "Antigravity",
        _ => id,
    }
}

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
        if let Some(index) = self.threads.iter().position(|row| row.id.as_ref() == STARTING) { threads.push(self.threads.swap_remove(index)); }
        threads.sort_by(|a, b| b.needs_you.cmp(&a.needs_you).then_with(|| b.updated_at.cmp(&a.updated_at)));
        self.available = Some(true);
        let mut agents = agents;
        for agent in &mut agents { agent.look = Look::new(agent.seed, &agent.traits); }
        (self.retired, self.agents) = agents.into_iter().partition(|agent| agent.retired);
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

    /// Shows the thread of `members` while the gateway makes it.
    pub fn start_thread(&mut self, members: Vec<Box<str>>, text: &str) {
        self.threads.retain(|row| row.id.as_ref() != STARTING);
        let title: String = text.lines().next().unwrap_or_default().chars().take(48).collect();
        // It stands first in the list: "~" sorts after every date.
        let thread = Thread { id: STARTING.into(), title: title.into(), last_message: text.into(), last_author: Some("".into()), lead: members.first().cloned().unwrap_or_default(), members, updated_at: "~".into(), ..Thread::default() };
        let index = self.threads.iter().take_while(|row| row.needs_you).count();
        self.threads.insert(index, thread);
        self.reset_new_thread();
        self.filter_threads();
    }

    /// The thread being made is `id` now.
    pub fn thread_started(&mut self, id: &str) {
        if self.threads.iter().any(|row| row.id.as_ref() == id) { self.threads.retain(|row| row.id.as_ref() != STARTING); }
        if let Some(row) = self.threads.iter_mut().find(|row| row.id.as_ref() == STARTING) { row.id = id.into(); }
        self.filter_threads();
    }

    pub fn unavailable(&mut self) {
        *self = Self::default();
        self.available = Some(false);
    }

    pub fn available(&self) -> bool {
        self.available == Some(true)
    }

    /// Whether there is an agent to talk to; without one, Build stands alone.
    pub(crate) fn has_agents(&self) -> bool { self.available() && !self.agents.is_empty() }

    pub(crate) fn denied(&self) -> bool {
        self.available == Some(false)
    }

    pub fn take_action(&mut self) -> Option<Action> {
        self.action.take()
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

    pub fn saved(&mut self, mut agent: Agent) {
        agent.look = Look::new(agent.seed, &agent.traits);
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
        (self.new_members, self.first_to, self.tried) = (None, None, false);
    }

    pub fn finish_connectors(&mut self) { self.connector_change = None; }

    /// The rows of a thread that are open belong to it alone.
    pub(crate) fn left_thread(&mut self) {
        self.expanded.clear();
        (self.continued, self.latest, self.head_menu) = (None, None, None);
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

    fn filter_threads(&mut self) {
        let mut matches = std::mem::take(&mut self.thread_matches);
        matches.clear();
        let query = self.find.as_deref().unwrap_or_default().trim().to_lowercase();
        let mut text = String::new();
        matches.extend(self.threads.iter().enumerate().filter_map(|(index, row)| {
            text.clear();
            text.push_str(row.title());
            for id in &row.members {
                text.push(' ');
                text.push_str(self.name(id));
            }
            text.push(' ');
            text.push_str(&row.last_message);
            (!query.is_empty() && text.to_lowercase().contains(&query)).then_some(index)
        }));
        self.thread_matches = matches;
    }

    #[cfg(feature = "fixtures")]
    pub fn perf_thread_search(&mut self, search: &str) { self.set_find(Some(search.into())); }

    #[cfg(feature = "fixtures")]
    pub fn perf_thread_menu(&mut self) {
        if let Some(thread) = self.threads.first() {
            self.menu = Some((list::MenuOf::Thread(thread.id.clone()), pxui::Point::new(120.0, 100.0)));
        }
    }

    pub(crate) fn set_find(&mut self, find: Option<Box<str>>) {
        self.find = find;
        self.filter_threads();
    }

    /// The agent `id`, retired ones included.
    fn agent(&self, id: &str) -> Option<&Agent> {
        self.agents.iter().chain(&self.retired).find(|agent| agent.id.as_ref() == id)
    }

    /// The name of the agent `id`, or the id when nobody knows it.
    fn name<'a>(&'a self, id: &'a str) -> &'a str { self.agent(id).map_or(id, |agent| agent.name.as_ref()) }

    /// A page of the Agents section. The host draws the log and the fields of a thread with `body`.
    pub(crate) fn draw(&mut self, ui: &mut Ui, store: &Store, route: &Route, panes: &mut Panes, body: Option<&mut Body<'_>>) -> Option<Route> {
        let next = match route {
            Route::Thread { .. } => self.draw_thread(ui, store, route, panes, body),
            Route::NewThread { .. } => {
                if let Some(body) = body { body(ui, route, crate::shell::ChatPart::Thread(self, panes)); }
                self.next.take()
            }
            Route::Crew { saved } => self.draw_sheet(ui, saved.as_deref()),
            Route::CrewAgent { id, .. } => self.draw_agent(ui, store, id, panes),
            Route::CrewEdit { id } if id.as_ref() == "new" => self.draw_new_agent(ui),
            Route::CrewEdit { id } => self.draw_builder(ui, store, id),
            _ => None,
        };
        let menu = self.draw_menu(ui);
        self.draw_confirm(ui, false).or(menu).or(next)
    }
}

pub fn agent_name<'a>(agents: &'a [Agent], id: &'a str) -> &'a str {
    agents.iter().find(|agent| agent.id.as_ref() == id).map_or(id, |agent| agent.name.as_ref())
}

/// The last part of a project key: "github.com/acme/deck" is "deck".
pub(crate) fn project_label(key: &str) -> &str {
    key.strip_prefix("folder:").unwrap_or(key).split('/').rfind(|part| !part.is_empty()).unwrap_or(key)
}

/// The name of the machine `node`, or its id.
/// The gateway lists its peers, never itself, so a machine that is not among them is its own.
fn machine_name<'a>(store: &'a Store, node: &'a str) -> &'a str {
    match store.gateways.iter().find(|row| row.id.as_ref() == node) {
        Some(row) => if row.name.is_empty() { node } else { &row.name },
        None => store.status.as_ref().and_then(|status| status.node_name.as_deref()).unwrap_or(node),
    }
}

/// A one-line label as wide as its text, cut at `max` with an ellipsis.
fn clipped(ui: &mut Ui, text: &str, label: Label, max: f32) -> pxui::Handle {
    let w = ui.text_service().width(text, label, None).unwrap_or(max).ceil().min(max);
    ui.label(text, label.w_px(w).ellipsis())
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

impl From<&Agent> for Draft {
    fn from(agent: &Agent) -> Self {
        Self {
            id: Some(agent.id.clone()),
            rev: agent.rev,
            name: agent.name.to_string(),
            seed: agent.seed,
            traits: agent.traits.clone(),
            look: agent.look,
            job: agent.job.to_string(),
            instructions: agent.instructions.to_string(),
            handles: agent.handles.join("\n"),
            hands_off: agent.hands_off.to_string(),
            done_when: agent.done_when.to_string(),
            builds: agent.builds,
            builds_max: agent.builds_max.unwrap_or(1),
            projects: agent.projects.clone(),
            exclude_projects: agent.exclude_projects.clone(),
            exclude_machines: agent.exclude_machines.clone(),
            ..Self::default()
        }
    }
}
