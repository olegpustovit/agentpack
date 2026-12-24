//! A thread (web threads/thread-pane.tsx): its head, the parts of its log a chat does not have, and who the next message goes to.
use app_core::text::Text;
use smallvec::SmallVec;
use super::face::{face, Mood};
use super::field::{tagged_area, Area};
use super::list::{landing, primary};
use super::pick::{picker, Choice};
use super::{harness_name, Action, Agent, Confirming, Crew, Draft, Thread, TurnActivity};
use crate::kit::{self, BODY, CTL, META, S, SMALL, TEXT2};
use crate::settings::{MemoryChange, Panes};
use crate::shell::build_list::{self, Glyph};
use crate::Route;
use app_core::client::Error;
use app_core::store::Store;
use app_core::time::now_ms;
use pxui::theme::{Look, States};
use pxui::ui::{key_of, Align, Edges, Justify, Node, Size};
use pxui::{Fill, Label, MenuItem, Pressable, Rect, Role, Ui};

/// Small and quiet words in the log, at the log's line height.
static NOTE: kit::Fit<Label> = kit::Fit(SMALL.0.line_height(20.8), SMALL.1.line_height(22.4));
static ASIDE: kit::Fit<Label> = kit::Fit(META.0.line_height(19.2), META.1.line_height(22.4));

const HARNESSES: [&str; 7] = ["claude", "codex", "opencode", "cursor", "omp", "grok", "agy"];

/// The host's part of a page.
pub type Body<'a> = dyn FnMut(&mut Ui, &Route, crate::shell::ChatPart<'_>) + 'a;

/// One line of a thread's log. A message's words are the host's row with the same id.
pub struct Post {
    pub id: u64,
    pub by: Box<str>,
    pub kind: PostKind,
}

pub enum PostKind {
    /// The person's message.
    Yours,
    /// An agent's message; `first` when somebody else spoke before.
    Reply { first: bool },
    Build { node: Box<str>, session: Box<str>, title: Box<str>, state: Box<str>, result: Box<str> },
    Handoff { from: Box<str>, to: Box<str>, objective: Box<str>, state: Box<str>, messages: Vec<(Box<str>, Box<str>)> },
    /// A settled request, a wake, a summary.
    Line(Box<str>),
    /// A settled request.
    Settled(Box<str>),
    Used(Vec<Box<str>>),
    Memory { id: Box<str>, change: Saved, text: Box<str> },
    /// `previous`: the parts of the author's charter this change replaced, by key.
    Notice { text: Box<str>, can_continue: bool, previous: Vec<(&'static str, Box<str>)> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Saved { Remembered, Proposed, ForgetRequested }

/// A request that waits for the person.
pub struct Ask {
    pub seq: u64,
    pub by: Box<str>,
    pub kind: AskKind,
}

pub enum AskKind {
    Build { objective: Box<str>, scope: Box<str>, project: Box<str>, machine: Box<str>, harness: Box<str>, done_when: Box<str> },
    Question { text: Box<str>, options: Vec<Box<str>> },
}

/// The parts of a charter an agent may change itself; `handles` has one per line.
pub const CHARTER: [&str; 6] = ["name", "job", "instructions", "handles", "hands_off", "done_when"];

fn charter_says(agent: &Agent, key: &str, old: &str) -> bool {
    match key {
        "name" => &*agent.name == old,
        "job" => &*agent.job == old,
        "instructions" => &*agent.instructions == old,
        "handles" => agent.handles.iter().map(|line| &**line).eq(old.lines()),
        "hands_off" => &*agent.hands_off == old,
        _ => &*agent.done_when == old,
    }
}

impl Crew {
    pub(super) fn draw_thread(&mut self, ui: &mut Ui, store: &Store, route: &Route, panes: &mut Panes, mut body: Option<&mut Body<'_>>) -> Option<Route> {
        let Route::Thread { id, context } = route else { return None };
        let Some(index) = self.threads.iter().position(|row| row.id == *id) else {
            let mut back = false;
            ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                back = kit::sticky_head(ui, "thread-head", "Back to Agents", |ui| { ui.label("Thread", BODY.weight(650).role(Role::Heading)); });
                ui.row(Node::row().w(Size::Grow).justify(Justify::Center).pad_x(*kit::ORIGIN).padding(Edges::ZERO.t(S[4])), |ui| {
                    ui.row(Node::row().w(Size::Grow).max_w(*kit::MEASURE), |ui| { ui.label("No such thread.", META.grow()); });
                });
            });
            return back.then_some(Route::Agents);
        };
        let now = ui.now();
        let thread = &mut self.threads[index];
        if thread.working { thread.working_since.get_or_insert(now); } else { thread.working_since = None; }
        if let Some(turn) = &mut thread.activity { turn.observed.get_or_insert(now); }
        let writable = self.thread_unavailable(id).is_none();
        let open = context.is_some() && self.threads[index].context.as_ref().is_some_and(|row| Some(&row.key) == context.as_ref());
        let over = open && ui.content_rect().w <= 1100.0;
        let mut next = None;
        ui.stack(Node::stack().w(Size::Grow).h(Size::Grow), |ui| {
            ui.row(Node::row().w(Size::Grow).h(Size::Grow), |ui| {
                ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                    next = self.draw_head(ui, index, context.as_deref(), writable);
                    if let Some(body) = &mut body { body(ui, route, crate::shell::ChatPart::Thread(self, panes)); }
                });
                if open && !over { next = self.draw_inspector(ui, store, index, panes, writable).or(next.take()); }
            });
            if over { next = self.draw_inspector(ui, store, index, panes, writable).or(next.take()); }
        });
        next.or_else(|| self.next.take())
    }

    fn draw_head(&mut self, ui: &mut Ui, index: usize, context: Option<&str>, writable: bool) -> Option<Route> {
        let phone = kit::phone();
        let thread = &self.threads[index];
        let harness = harness_label(thread, self.harness_pending.as_ref() == Some(&thread.id));
        let (mut next, mut opened, mut stop) = (None, None, false);
        let back = kit::sticky_head(ui, "thread-head", "Back to Agents", |ui| {
            ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
                if !phone {
                    ui.row(kit::FIT, |ui| for agent in thread.members.iter().filter_map(|id| self.agent(id)).take(3) { face(ui, key_of(0, &agent.id), &agent.look, &agent.name, 24.0, Mood::Idle); });
                }
                ui.label(thread.title(), BODY.weight(650).grow().ellipsis().role(Role::Heading));
            });
            if !phone && !thread.replied.is_empty() {
                let press = quiet_pressed(ui, "thread-context", "Context", context.is_some());
                if press.clicked { next = Some(context_route(thread, context)); }
            }
            if !phone && writable {
                let word = kit::quiet(ui, "thread-harness", &harness);
                ui.a11y_name(&word.handle, "Coding agent");
                if word.clicked { opened = Some((HeadMenu::Harness, ui.rect(&word.handle))); }
            }
            if thread.working && !phone && writable && kit::word(ui, "stop-thread", "Stop").clicked { stop = true; }
            let more = kit::quiet(ui, "more", "More");
            if more.clicked { opened = Some((HeadMenu::More, ui.rect(&more.handle))); }
        });
        if !self.harnesses_asked && self.action.is_none() {
            self.harnesses_asked = true;
            self.action = Some(Action::ReadHarnesses);
        }
        if opened.is_some() { self.head_menu = opened; }
        if stop { self.action = Some(Action::StopThread(self.threads[index].id.clone())); }
        if back { return Some(Route::Agents); }
        next.or_else(|| self.draw_head_menu(ui, index, context))
    }

    fn draw_head_menu(&mut self, ui: &mut Ui, index: usize, context: Option<&str>) -> Option<Route> {
        let (which, anchor) = self.head_menu?;
        let thread = &self.threads[index];
        let id = thread.id.clone();
        let mut next = None;
        let done = match which {
            HeadMenu::Harness => {
                // Those installed and signed in, and the one that is set.
                let offered = HARNESSES.into_iter().filter(|id| thread.harness.as_ref() == *id || self.harnesses.as_ref().is_none_or(|rows| rows.iter().any(|row| row.as_ref() == *id)));
                let choices: Vec<_> = std::iter::once("").chain(offered).collect();
                let names: Vec<_> = choices.iter().map(|id| format!("{}{}", if thread.harness.as_ref() == *id { "✓ " } else { "" }, if id.is_empty() { "Auto" } else { harness_name(id) })).collect();
                let items: Vec<_> = names.iter().map(|name| MenuItem::new(name)).collect();
                let menu = kit::menu_under(ui, "thread-menu", anchor, true, "Coding agent", &items);
                if let Some(harness) = menu.chosen.and_then(|index| choices.get(index)).filter(|harness| **harness != thread.harness.as_ref()) {
                    self.harness_pending = Some(id.clone());
                    self.action = Some(Action::ThreadHarness { thread: id, rev: thread.rev, harness });
                }
                menu.dismissed || menu.chosen.is_some()
            }
            HeadMenu::More => {
                let phone = kit::phone();
                let checking = self.delete_failed.as_ref() == Some(&id);
                let mut items = Vec::with_capacity(4);
                if phone && !thread.replied.is_empty() { items.push(MenuItem::new("Context").id(0)); }
                if phone && thread.working { items.push(MenuItem::new("Stop").id(1)); }
                items.push(if checking { MenuItem::new("Check thread deletion").id(3) } else { MenuItem::new("Delete thread").id(2).disabled(self.deleting.is_some()) });
                let menu = kit::menu_under(ui, "thread-menu", anchor, true, "More", &items);
                match menu.chosen_id {
                    Some(0) => next = Some(context_route(thread, context)),
                    Some(1) => self.action = Some(Action::StopThread(id)),
                    Some(2) => self.confirming = Some(Confirming::Thread(id)),
                    Some(3) => self.action = Some(Action::CheckThreadDeletion(id)),
                    _ => {}
                }
                menu.dismissed || menu.chosen.is_some()
            }
        };
        if done { self.head_menu = None; }
        next
    }

    /// Draws what `post` adds around its message, or all of it when it is not one. Returns whether the host still draws the message.
    pub fn draw_post(&mut self, ui: &mut Ui, post: &Post, thread: &str, context: Option<&str>, store: &Store, panes: &mut Panes) -> bool {
        let writable = self.thread_unavailable(thread).is_none();
        let start = context.and(self.threads.iter().find(|row| row.id.as_ref() == thread)).and_then(|row| row.context.as_ref());
        if let Some(start) = start.filter(|row| row.detail.context_start_seq == Some(post.id)) { self.context_start(ui, start.key.split('@').next().unwrap_or_default(), matches!(post.kind, PostKind::Yours)); }
        match &post.kind {
            PostKind::Yours => return true,
            PostKind::Reply { first } => {
                if *first { self.draw_author(ui, post, thread, context); }
                return true;
            }
            PostKind::Build { node, session, title, state, result } => self.draw_build(ui, store, node, session, title, state, result),
            PostKind::Handoff { from, to, objective, state, messages } => self.draw_handoff(ui, post.id, from, to, objective, state, messages),
            PostKind::Line(text) => one_line(ui, 0.0, |ui, max| words(ui, text, NOTE.color(TEXT2), max)),
            PostKind::Settled(text) => settled(ui, |ui| { ui.label(text, ASIDE.grow().wrap()); }),
            PostKind::Used(ids) => {
                let used: Vec<_> = ids.iter().filter(|id| panes.live_fact(id).is_some()).collect();
                if used.is_empty() { return false; }
                let open = self.expanded.contains(&post.id);
                let text = format!("Used {} {}", used.len(), if used.len() == 1 { "memory" } else { "memories" });
                let press = ui.pressable("used", kit::FIT.role(Role::Button).min_h(*CTL).align(Align::Center).padding(Edges::ZERO.t(1.0).b(-1.0)), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label(&text, SMALL.color(TEXT2)); });
                kit::expandable(ui, &press.handle, open);
                ui.a11y_name(&press.handle, &text);
                if press.clicked { self.toggle(post.id); }
                if open {
                    let list = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(1.0 + S[4])).role(Role::List), |ui| for id in &used { panes.draw_loaded_fact(ui, id, id, "memory", writable); });
                    kit::left_bar(ui, &list, 1.0, TEXT2, 0.0);
                }
            }
            PostKind::Memory { id, change, text } => self.draw_saved(ui, post, id, *change, text, panes, writable),
            PostKind::Notice { text, can_continue, previous } => {
                let (mut go, mut undo) = (false, false);
                let agent = self.agent(&post.by).filter(|agent| !agent.retired && previous.iter().any(|(key, old)| !charter_says(agent, key, old)));
                one_line(ui, 0.0, |ui, max| {
                    words(ui, text, NOTE.color(TEXT2), max);
                    if *can_continue && writable && self.continued != Some(post.id) { go = kit::word(ui, "continue", "Continue").clicked; }
                    if agent.is_some() { undo = kit::word(ui, "undo", "Undo").clicked; }
                });
                if let Some(agent) = agent.filter(|_| undo) {
                    let mut draft = Draft::from(agent);
                    for (key, old) in previous {
                        let field = match *key { "name" => &mut draft.name, "job" => &mut draft.job, "instructions" => &mut draft.instructions, "handles" => &mut draft.handles, "hands_off" => &mut draft.hands_off, _ => &mut draft.done_when };
                        *field = old.to_string();
                    }
                    self.action = Some(Action::SaveAgent(draft));
                }
                if go {
                    self.continued = Some(post.id);
                    self.action = Some(Action::ContinueThread(thread.into()));
                }
            }
        }
        false
    }

    fn toggle(&mut self, id: u64) {
        if let Some(index) = self.expanded.iter().position(|row| *row == id) { self.expanded.swap_remove(index); } else { self.expanded.push(id); }
    }

    fn context_start(&self, ui: &mut Ui, agent: &str, yours: bool) {
        // It stands 12 px after the entry before it; the room before the person's message comes after it.
        let node = if yours { Node::row().margin(Edges::ZERO.t(S[4] - 32.0)).padding(Edges::ZERO.t(2.0).b(32.0)) } else { Node::row().padding(Edges::ZERO.t(2.0).b(S[4])) };
        let line = ui.row(node.w(Size::Grow), |ui| { ui.label_fmt(format_args!("{}'s context starts here", self.name(agent)), ASIDE.weight(600).color(kit::TEXT)); });
        ui.canvas_over(&line, |paint, rect| paint.fill(Rect::new(rect.x, rect.y, rect.w, 2.0), Fill::new(kit::ink(kit::TEXT))));
    }

    fn draw_author(&mut self, ui: &mut Ui, post: &Post, thread: &str, context: Option<&str>) {
        let Some(agent) = self.agent(&post.by) else { return };
        let mut next = None;
        ui.row(kit::FIT.gap(S[4]).align(Align::Center), |ui| {
            let link = ui.pressable("author", kit::FIT.gap(S[2]).align(Align::Center).role(Role::Link), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
                face(ui, "face", &agent.look, "", 24.0, Mood::Idle);
                ui.label(&agent.name, BODY.weight(650).line_height(if kit::phone() { 27.2 } else { 22.4 }));
            });
            ui.a11y_name(&link.handle, &agent.name);
            if link.clicked { next = Some(Route::CrewAgent { id: agent.id.clone(), oauth_login: None }); }
            let Some(context) = context else { return };
            let own = text!("{}@{}", agent.id, post.id);
            // The bare agent means its latest reply.
            let shown = context == own || (context == agent.id.as_ref() && self.latest.as_ref().is_some_and(|(by, id)| *by == agent.id && *id == post.id));
            let show = ui.pressable("show-context", kit::FIT.role(Role::Button).min_h(if kit::phone() { *CTL } else { 0.0 }).align(Align::Center), &Pressable::DEFAULT.look(&kit::WASH).selected(shown), |ui, _| {
                let style = if shown { META.weight(700).color(kit::TEXT) } else { *META };
                let text = ui.label(if shown { "Shown in context" } else { "Show context" }, style);
                if shown { kit::underline(ui, &text, style); }
            });
            ui.a11y_name(&show.handle, if shown { "Shown in context" } else { "Show context" });
            if show.clicked { next = Some(Route::Thread { id: thread.into(), context: Some(own.into()) }); }
        });
        if next.is_some() { self.next = next; }
    }

    /// The card of a build: its newest state, or what its chat does now.
    fn draw_build(&mut self, ui: &mut Ui, store: &Store, node: &str, id: &str, title: &str, state: &str, result: &str) {
        let live = store.sessions.iter().find(|row| row.id.as_ref() == id);
        let label = live.map(build_list::session_label);
        let title = label.as_ref().map_or(if title.is_empty() { "Build" } else { title }, |label| label);
        let state = build_state(live.map(|row| build_list::glyph(store, row, now_ms())), state);
        let bold = !matches!(state, "done" | "completed");
        let chats = live.map_or(0, |row| started(store, &row.id));
        let chats = match chats { 0 => Text::default(), 1 => "1 chat".into(), _ => text!("{chats} chats") };
        let place = live.map_or([result, "", ""], |row| [if state == "failed" { result } else { chats.as_str() }, build_list::project_label(row), build_list::machine_name(store, row)]);
        let node = live.map_or(node, |row| &row.node_id);
        let card = ui.pressable("build-card", Node::column().w(Size::Grow).padding(Edges::new(2.0 + S[4], S[0], 0.0, S[0])).role(Role::Link), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
            let style = SMALL.weight(650).line_height(20.0);
            let name = super::clipped(ui, title, style, ui.content_rect().w - 2.0 * *kit::ORIGIN);
            kit::underline(ui, &name, style);
            ui.row(Node::row().w(Size::Grow), |ui| {
                let meta = META.line_height(20.0);
                ui.label("Build", meta);
                if !state.is_empty() {
                    ui.label(" · ", meta);
                    ui.label(state, if bold { meta.weight(700).color(kit::TEXT) } else { meta });
                }
                let rest = place.iter().filter(|text| !text.is_empty()).fold(Text::default(), |mut all, text| { all.push_str(" · "); all.push_str(text); all });
                ui.label(&rest, meta.grow().ellipsis());
            });
        });
        kit::left_bar(ui, &card.handle, 2.0, kit::TEXT, 0.0);
        ui.a11y_name(&card.handle, title);
        if card.clicked && !id.is_empty() && !node.is_empty() { self.next = Some(Route::Session { machine: node.into(), id: id.into(), filters: Default::default() }); }
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_handoff(&mut self, ui: &mut Ui, id: u64, from: &str, to: &str, objective: &str, state: &str, messages: &[(Box<str>, Box<str>)]) {
        let open = self.expanded.contains(&id);
        let looks = if messages.is_empty() { const { &pxui::theme::States::of(Look::NONE) } } else { &kit::WASH };
        let row = ui.pressable("handoff", Node::row().role(Role::Button).w(Size::Grow).min_h(*CTL).padding(Edges::ZERO.t(1.0).b(-1.0)).gap(S[3]).align(Align::Center), &Pressable::DEFAULT.look(looks), |ui, _| {
            ui.row(kit::FIT, |ui| {
                ui.label_fmt(format_args!("{} → ", self.name(from)), *SMALL);
                ui.label(self.name(to), SMALL.weight(650));
            });
            super::clipped(ui, objective, *SMALL, ui.content_rect().w * 0.5);
            if !state.is_empty() { ui.label(state, SMALL.color(TEXT2)); }
        });
        ui.a11y_name(&row.handle, &text!("{} → {}", self.name(from), self.name(to)));
        if messages.is_empty() { return; }
        kit::expandable(ui, &row.handle, open);
        if row.clicked { self.toggle(id); }
        if open {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.l(S[5])), |ui| for (by, text) in messages { ui.label_fmt(format_args!("{}: {text}", self.name(by)), SMALL.color(TEXT2).grow().wrap()); });
        }
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_saved(&mut self, ui: &mut Ui, post: &Post, id: &str, change: Saved, text: &str, panes: &mut Panes, writable: bool) {
        let who = self.name(&post.by);
        let live = panes.live_fact(id).map(|row| (row.id.clone(), row.text.clone(), row.lead.is_some()));
        let Some((fact, text, proposed)) = live else {
            if change == Saved::ForgetRequested || text.is_empty() { return; }
            let verb = if change == Saved::Proposed { "proposed" } else { "remembered" };
            return one_line(ui, 0.0, |ui, max| words(ui, &format!("{who} {verb}: {text}"), NOTE.color(TEXT2), max));
        };
        let forget = change == Saved::ForgetRequested;
        if forget && self.expanded.contains(&post.id) { return; }
        let waits = forget || proposed;
        let (verb, yes, no) = if forget { ("wants to forget", Some(("Forget", MemoryChange::Forget)), ("Keep", MemoryChange::Dismiss)) }
            else if proposed { ("wants to remember", Some(("Approve", MemoryChange::Approve)), ("Dismiss", MemoryChange::Dismiss)) }
            else { ("will remember", None, ("Undo", MemoryChange::Forget)) };
        let (mut chosen, mut kept) = (None, false);
        one_line(ui, if waits { 6.0 } else { 0.0 }, |ui, max| {
            words(ui, &format!("{who} {verb}: {text}"), NOTE.color(if waits { kit::TEXT } else { TEXT2 }), max);
            if !writable { return; }
            if let Some((name, change)) = &yes { if kit::word(ui, "yes", name).clicked { chosen = Some(change.clone()); } }
            if kit::quiet(ui, "no", no.0).clicked { (chosen, kept) = (Some(no.1.clone()), forget); }
        });
        if kept { self.expanded.push(post.id); }
        if let Some(change) = chosen { panes.change_fact(&fact, change); }
    }

    /// A message on its way: it looks as it will stay. Returns whether to send it again.
    pub fn draw_sent(&self, ui: &mut Ui, (text, files): (&str, &[app_core::images::Attachment]), failed: Option<&Error>) -> bool {
        let mut retry = false;
        ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(24.0).b(S[3])), |ui| {
            crate::chat::sent_message(ui, text, files.iter().map(|file| file.name()));
            let Some(error) = failed else { return };
            settled(ui, |ui| {
                ui.label(error.kind.outbox_reason().unwrap_or("Couldn't send message"), *META);
                crate::shell::copy_trace(ui, error.trace.as_deref());
                if error.kind != app_core::client::ErrorKind::NeedsUpdate { retry = kit::quiet(ui, "retry", "Retry").clicked; }
            });
        });
        retry
    }

    /// Why nothing can be sent to `id` now, in place of its message field.
    pub fn draw_unavailable(&mut self, ui: &mut Ui, id: &str) {
        let Some(label) = self.thread_unavailable(id) else { return };
        if kit::banner(ui, "retry-thread", kit::Tone::Info, label, if label == "Needs update" { "" } else { "Retry" }) { self.action = Some(Action::ReadThread); }
    }

    /// The end of the log: who works, on what and for how long, or how the last turn ended.
    pub fn draw_working(&mut self, ui: &mut Ui, id: &str) {
        let Some(thread) = self.threads.iter().find(|row| row.id.as_ref() == id) else { return };
        if self.thread_unavailable(id).is_some() { return; }
        let turn = thread.activity.as_ref();
        let running = turn.filter(|turn| !turn.done);
        let step = running.and_then(|turn| turn.step.as_deref());
        let busy = thread.working && !thread.needs_you;
        let mood = if !busy { Mood::Idle } else if let Some(step) = step { Mood::of_step(step) } else if running.is_some() { Mood::Thinking } else { Mood::Idle };
        let slot = ui.node("landing", Node::DEFAULT.w(Size::Grow));
        let mood = landing(ui, &slot, mood, 0.7);
        let who = running.or(turn).map(|turn| turn.agent.as_ref()).filter(|id| !id.is_empty()).unwrap_or(&thread.working_agent);
        let size = if kit::phone() { 40.0 } else { 32.0 };
        let shows = |ui: &mut Ui, mood: Mood| { if let Some(agent) = self.agent(who) { face(ui, "face", &agent.look, "", size, mood); } };
        let row = Node::row().w(Size::Grow).gap(S[2]).align(Align::Center);
        if busy {
            let since = running.and_then(TurnActivity::started_at).or(thread.working_since).unwrap_or(ui.now());
            let name = self.name(who);
            // The step wraps before the time beside it.
            let wide = match ui.rect(&slot).w { 0.0 => { ui.repaint_after(0.0); ui.content_rect().w } wide => wide };
            let line = ui.row(row.role(Role::StatusBar), |ui| {
                shows(ui, mood);
                ui.row(kit::FIT, |ui| match step {
                    Some(step) => {
                        let room = (wide - size - 2.0 * S[2] - 64.0 - ui.text_service().width(name, ASIDE.weight(600), None).unwrap_or_default()).max(80.0);
                        ui.label(name, ASIDE.weight(600).color(kit::TEXT));
                        crate::motion::arrive(ui, key_of(0, step), crate::motion::Move::Fill, 0.0, |ui| crate::motion::sweep(ui, &text!(" · {step}"), *ASIDE, room));
                    }
                    None if running.is_some() => { ui.label_fmt(format_args!("{name} is working"), *ASIDE); }
                    None if !who.is_empty() => { ui.label_fmt(format_args!("Waiting for {name} to start"), *ASIDE); }
                    None => { ui.label("Waiting to start", *ASIDE); }
                });
                crate::chat::seconds(ui, ui.now() - since, *ASIDE);
            });
            ui.a11y_name(&line, &text!("{name} is working"));
        } else if mood == Mood::Found {
            ui.row(row, |ui| {
                shows(ui, mood);
                ui.row(kit::FIT, |ui| {
                    ui.label(self.name(who), ASIDE.weight(600).color(kit::TEXT));
                    ui.label(" · Done", *ASIDE);
                });
            });
        } else if !thread.working && matches!(thread.last_turn.as_ref(), "failed" | "interrupted") {
            let failed = thread.last_turn.as_ref() == "failed";
            let last = self.latest.as_ref().map_or(thread.lead.as_ref(), |(by, _)| by);
            let who = if thread.working_agent.is_empty() { last } else { &thread.working_agent };
            settled(ui, |ui| {
                if let Some(agent) = self.agent(who) { face(ui, "face", &agent.look, "", size, if failed { Mood::Failed } else { Mood::Stopped }); }
                ui.label_fmt(format_args!("{} couldn't reply. Send again to retry.", self.name(who)), ASIDE.grow().wrap());
            });
        }
    }

    /// The first request that waits for the person. Returns the answer.
    pub fn draw_ask(&mut self, ui: &mut Ui, asks: &[Ask], store: &Store, failed: bool) -> Option<Box<str>> {
        let ask = asks.first()?;
        let mut draft = std::mem::take(&mut self.reply);
        let reply = &mut draft;
        if reply.0 != ask.seq { *reply = (ask.seq, String::new()); }
        let who = self.agent(&ask.by).map_or("The agent", |agent| agent.name.as_ref());
        let look = self.agent(&ask.by).map(|agent| agent.look);
        let title = kit::HEAD.line_height(if kit::phone() { 25.0 } else { 20.0 });
        let mut answer = None;
        let phone = kit::phone();
        let count = |ui: &mut Ui| { if asks.len() > 1 { ui.label_fmt(format_args!("1 of {}", asks.len()), SMALL.line_height(20.0).color(kit::ON_SIGNAL)); } };
        let slab = Node::column().w(Size::Grow).pad(S[5]).look(Look::NONE.fill(kit::ink(kit::SIGNAL)));
        let ink = |label: Label| label.color(kit::ON_SIGNAL);
        // A phone's slab goes from edge to edge.
        let pad = if phone { 0.0 } else { *kit::ORIGIN };
        ui.row(Node::row().w(Size::Grow).pad_x(pad).justify(Justify::Center), |ui| { ui.column(Node::column().w(Size::Grow).max_w(*kit::MEASURE), |ui| {
            let card = ui.column(slab, |ui| match &ask.kind {
                AskKind::Build { objective, scope, project, machine, harness, done_when } => {
                    let node = if phone { Node::column() } else { Node::row().align(Align::Center) };
                    let card = ui.node("request", node.w(Size::Grow).gap(if phone { S[3] } else { S[5] }));
                    ui.within(&card, &mut |ui| {
                        ui.column(Node::column().w(Size::Grow), |ui| {
                            ui.row(Node::row().w(Size::Grow).gap(S[3]), |ui| {
                                if let Some(look) = &look { face(ui, "face", look, "", 24.0, Mood::Needs); }
                                ui.label_fmt(format_args!("{who} wants to start a build"), ink(title).wrap());
                                count(ui);
                            });
                            if !objective.is_empty() {
                                ui.node("gap", Node::DEFAULT.h_px(S[1]));
                                ui.label(objective, ink(SMALL.font(kit::MONO)).grow().wrap());
                            }
                            let text = if !scope.is_empty() { scope.to_string() } else {
                                let place = [super::project_label(project), super::machine_name(store, machine)].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>();
                                let place = if project.is_empty() { String::new() } else { place.join(" on ") };
                                let harness = if harness.is_empty() { "" } else { harness_name(harness) };
                                let done = if done_when.is_empty() { String::new() } else { format!("done when {done_when}") };
                                [place.as_str(), harness, &done].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ")
                            };
                            if !text.is_empty() {
                                ui.node("gap-scope", Node::DEFAULT.h_px(S[1]));
                                ui.label(&text, ink(*META).grow().wrap());
                            }
                        });
                        ui.row(if phone { Node::row().w(Size::Grow) } else { kit::FIT }.gap(S[3]), |ui| {
                            if slab_button(ui, "not-now", "Not now", false, SMALL.weight(700), phone) { answer = Some("not now".into()); }
                            if slab_button(ui, "start", "Start", true, SMALL.weight(700), phone) { answer = Some("start".into()); }
                        });
                    });
                }
                AskKind::Question { text, options } => {
                    ui.row(kit::FIT.gap(S[3]).align(Align::Center).padding(Edges::ZERO.b(S[1])), |ui| {
                        if let Some(look) = &look { face(ui, "face", look, "", 24.0, Mood::Needs); }
                        ui.label_fmt(format_args!("{who} asks"), ink(*SMALL));
                    });
                    ui.row(Node::row().w(Size::Grow).gap(S[3]), |ui| { ui.label(text, ink(title).wrap()); count(ui); });
                    ui.node("gap", Node::DEFAULT.h_px(S[2]));
                    if options.is_empty() {
                        ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center), |ui| {
                            let enter = slab_line(ui, "Answer", "Your answer", &mut reply.1);
                            let ready = !reply.1.trim().is_empty();
                            if (slab_button(ui, "send-answer", "Answer", true, BODY.weight(600), false) || enter) && ready { answer = Some(reply.1.trim().into()); }
                        });
                    } else {
                        ui.row(Node::row().w(Size::Grow).gap(S[1]).wrap(), |ui| for option in options { if slab_button(ui, key_of(0, option), option, false, BODY.weight(600), false) { answer = Some(option.clone()); } });
                    }
                }
            });
            ui.set_role(&card, Role::Group, pxui::A11yStates::NONE);
            ui.a11y_name(&card, "Requests from the agent");
            if failed { ui.label("Couldn't answer. Choose again to retry.", META.color(kit::DANGER)); }
        }); });
        self.reply = draft;
        answer
    }

    /// The foot of the composer: who the message goes to.
    pub fn draw_to(&mut self, ui: &mut Ui, id: &str) {
        let mut pick = std::mem::take(&mut self.pick);
        let chosen = self.draw_recipients(ui, id, &mut pick);
        self.pick = pick;
        if let Some(chosen) = chosen { self.recipient = chosen; }
    }

    // Returns the pick: a member of the thread, or its lead as `None`.
    fn draw_recipients(&self, ui: &mut Ui, id: &str, pick: &mut super::pick::Open) -> Option<Option<(Box<str>, Box<str>)>> {
        let thread = self.threads.iter().find(|row| row.id.as_ref() == id)?;
        let members: SmallVec<[_; 16]> = thread.members.iter().filter_map(|id| self.agent(id)).collect();
        let Some(lead) = members.iter().position(|agent| agent.id == thread.lead).or((!members.is_empty()).then_some(0)) else { return None };
        let mut order = members.clone();
        let first = order.remove(lead);
        order.insert(0, first);
        let here = self.addressing.thread.as_ref() == id;
        let tagged = self.addressing.member.filter(|_| here).and_then(|index| self.agents.get(index));
        let outside = Text::joined(", ", self.addressing.outside.iter().filter(|_| here).filter_map(|index| Some(&self.agents.get(*index)?.name)));
        let lead_name = if members.len() > 1 { text!("{}, lead", first.name) } else { (&*first.name).into() };
        let label = |index: usize| if index == 0 { lead_name.as_str() } else { order[index].name.as_ref() };
        let current = self.recipient(id).and_then(|id| order.iter().position(|agent| agent.id.as_ref() == id)).unwrap_or(0);
        let mut chosen = None;
        ui.row(kit::FIT.gap(S[1]).align(Align::Center), |ui| {
            ui.label("To", *SMALL);
            match tagged {
                Some(agent) => { ui.label(&agent.name, *SMALL); }
                None if members.len() < 2 => { ui.label(label(0), *SMALL); }
                None => chosen = picker(ui, "recipient", pick, "To", label(current), *SMALL, (0..order.len()).map(|index| Choice { look: (index > 0).then(|| &order[index].look), ..Choice::new(label(index)) }), Some(current)),
            }
            if !outside.is_empty() {
                ui.label_fmt(format_args!("· {} {} in this thread", outside, if self.addressing.outside.len() > 1 { "aren't" } else { "isn't" }), SMALL.color(TEXT2));
            }
        });
        chosen.map(|index| (index > 0).then(|| (Box::from(id), order[index].id.clone())))
    }

    /// New thread: who is in it and its first message. Returns whether it goes out.
    pub fn draw_new_thread(&mut self, ui: &mut Ui, with: Option<&str>, text: &mut String, fresh: bool) -> bool {
        let mut pick = std::mem::take(&mut self.pick);
        let mut tag = std::mem::take(&mut self.tag);
        let members = self.new_members(with);
        let (mut gone, mut added, mut first) = (None, None, None);
        let count = members.len();
        let mut submit = false;
        let (ready, named) = (!text.trim().is_empty() && count > 0, self.named(text, members));
        kit::page(ui, "crew-pane", |ui| { ui.column(Node::column().w(Size::Grow).gap(S[5]), |ui| {
            kit::headline(ui, "New thread", false);
            ui.row(Node::row().w(Size::Grow).gap(S[3]).wrap(), |ui| {
                let big = BODY.size(20.0).line_height(34.0).tracking(-0.015);
                ui.label("With", big.color(TEXT2));
                for (index, id) in members.iter().enumerate() {
                    let name = self.name(id);
                    ui.id(key_of(0, id), |ui| { ui.row(kit::FIT.gap(S[2]), |ui| {
                        ui.label(name, big.weight(650));
                        let cross = ui.pressable("remove", kit::FIT.role(Role::Button).pad_x(S[1]), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label("×", big.weight(650)); });
                        ui.a11y_name(&cross.handle, &text!("Remove {name}"));
                        if cross.clicked { gone = Some(index); }
                    }); });
                }
                let rest: SmallVec<[_; 16]> = self.agents.iter().filter(|agent| !members.contains(&agent.id)).collect();
                if !rest.is_empty() {
                    let items = rest.iter().map(|agent| Choice { look: Some(&agent.look), detail: &agent.job, ..Choice::new(&agent.name) });
                    if let Some(index) = picker(ui, "add-agent", &mut pick, "Add agent", "add", big.weight(650), items, None) { added = Some(rest[index].id.clone()); }
                }
            });
            ui.column(Node::column().w(Size::Grow), |ui| {
                let max = ui.content_rect().h * 0.4;
                let names: SmallVec<[_; 16]> = members.iter().map(|id| self.name(id)).collect();
                submit |= tagged_area(ui, "first-message", text, &Area { names: &names, name: "First message", placeholder: "Message", body: *kit::CHAT, line: 21.75, min: 120.0, max, pad: S[3], grab: fresh, enter: true, ..Area::DEFAULT }, &mut tag);
                ui.row(Node::row().w(Size::Grow).justify(Justify::SpaceBetween).align(Align::Center).gap(S[5]).padding(Edges::ZERO.t(S[2])), |ui| {
                    ui.row(kit::FIT.gap(S[1]).align(Align::Center), |ui| {
                        if members.is_empty() { return; }
                        ui.label("To", *SMALL);
                        if !named.is_empty() || members.len() < 2 {
                            let names = if named.is_empty() { self.name(&members[0]).into() } else { Text::joined(", ", named.iter().map(|id| self.name(id))) };
                            ui.label(&names, *SMALL);
                        } else {
                            let current = self.first_to.as_ref().and_then(|to| members.iter().position(|id| id == to)).unwrap_or(0);
                            let items = members.iter().map(|id| Choice { look: self.agent(id).map(|agent| &agent.look), detail: self.agent(id).map_or("", |agent| &agent.job), ..Choice::new(self.name(id)) });
                            if let Some(index) = picker(ui, "first-to", &mut pick, "To", self.name(&members[current]), SMALL.weight(650), items, Some(current)) { first = Some(members[index].clone()); }
                        }
                    });
                    submit |= primary(ui, "start-thread", "Start", !ready).clicked;
                });
                let missing = if text.trim().is_empty() { "Write a message first." } else if members.is_empty() { "Choose an agent first." } else { "" };
                if self.tried && !missing.is_empty() {
                    ui.row(Node::row().w(Size::Grow).justify(Justify::End).padding(Edges::ZERO.t(S[1])), |ui| { ui.label(missing, *META); });
                }
            });
        }); });
        if gone.is_some() || added.is_some() {
            let mut members = members.to_vec();
            if let Some(index) = gone { members.remove(index); }
            members.extend(added);
            self.new_members = Some(members);
            ui.request_frame();
        }
        if first.is_some() { self.first_to = first; }
        (self.pick, self.tag) = (pick, tag);
        if submit { self.tried = !ready; }
        submit && ready
    }

    /// The first member a new thread's message goes to.
    pub fn first_recipient(&self, with: Option<&str>, text: &str) -> Option<Box<str>> {
        let members = self.new_members(with);
        self.named(text, members).into_iter().next().or_else(|| self.first_to.clone().filter(|to| members.contains(to))).or_else(|| members.first().cloned())
    }
}

#[derive(Clone, Copy)]
pub(super) enum HeadMenu { Harness, More }

/// Opens the latest reply's context, or closes it.
/// What a build's card says: a chat at work first, then how the build ended.
fn build_state(live: Option<Glyph>, state: &str) -> &str {
    match live {
        Some(Glyph::NeedsYou) => "needs you",
        Some(Glyph::Running) => "working",
        Some(_) if state != "failed" => "done",
        _ => state,
    }
}

#[cfg(test)]
#[test]
fn a_build_that_failed_never_says_done() {
    assert_eq!(build_state(Some(Glyph::Idle), "failed"), "failed");
    assert_eq!(build_state(Some(Glyph::Idle), "finished"), "done");
    assert_eq!(build_state(Some(Glyph::Running), "failed"), "working");
    assert_eq!(build_state(None, "completed"), "completed");
}

fn context_route(thread: &Thread, context: Option<&str>) -> Route {
    Route::Thread { id: thread.id.clone(), context: if context.is_some() { None } else { thread.context.as_ref().map(|row| Box::from(row.key.split('@').next().unwrap_or_default())).or_else(|| thread.replied.last().cloned()) } }
}

fn harness_label(thread: &Thread, pending: bool) -> Text {
    if pending { return "Changing…".into(); }
    if !thread.harness.is_empty() { return harness_name(&thread.harness).into(); }
    thread.context.as_ref().and_then(|row| row.harness.as_deref()).map_or_else(|| "Auto".into(), |harness| text!("Auto · {}", harness_name(harness)))
}

/// How many open chats `id` and those it started have started.
fn started(store: &Store, id: &str) -> usize {
    let mut family: SmallVec<[&str; 16]> = smallvec::smallvec![id];
    let mut at = 0;
    while let Some(parent) = family.get(at).copied() {
        for row in store.sessions.iter().filter(|row| row.closed_at.is_none() && row.parent_id.as_ref() == parent) {
            if !family.contains(&row.id.as_ref()) { family.push(&row.id); }
        }
        at += 1;
    }
    family.len() - 1
}

/// A line of the log that wraps where it must. `f` gets the width there is.
fn one_line(ui: &mut Ui, bar: f32, mut f: impl FnMut(&mut Ui, f32)) {
    let pad = if bar > 0.0 { bar + S[4] } else { 0.0 };
    let drop = if kit::phone() { 0.0 } else { 1.0 };
    let row = ui.node("line", Node::row().w(Size::Grow).min_h(*CTL).align(Align::Center).padding(Edges::new(pad, drop, 0.0, -drop)));
    let w = ui.rect(&row).w;
    ui.within(&row, &mut |ui| { ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center).wrap(), |ui| f(ui, if w > 0.0 { w - pad } else { f32::MAX })); });
    if ui.rect(&row).w != w { ui.request_frame(); }
    if bar > 0.0 { kit::left_bar(ui, &row, bar, kit::SIGNAL, 0.0); }
}

/// Words as wide as they are, wrapped at `max`.
fn words(ui: &mut Ui, text: &str, label: Label, max: f32) {
    let w = ui.text_service().width(text, label, None).unwrap_or(max).ceil();
    ui.label(text, if w > max { label.w_px(max).wrap() } else { label });
}

fn settled(ui: &mut Ui, mut f: impl FnMut(&mut Ui)) { ui.row(Node::row().w(Size::Grow).min_h(*kit::ROW).gap(S[2]).align(Align::Center), |ui| f(ui)); }

/// A quiet word that stays pressed while what it opens is open.
fn quiet_pressed(ui: &mut Ui, key: &'static str, text: &str, on: bool) -> pxui::Response {
    const ON: States = States::of(Look::NONE.fill(kit::ink(kit::PRESS)));
    let press = ui.pressable(key, kit::FIT.role(Role::Button).h_px(*CTL).align(Align::Center), &Pressable::DEFAULT.look(if on { &ON } else { &kit::WASH }).selected(on), |ui, state| {
        ui.label(text, SMALL.weight(500).color(if on || state.hovered { kit::TEXT } else { TEXT2 }));
    });
    ui.a11y_name(&press.handle, text);
    press
}

/// A button on the lime slab, as wide as its share of the line when `grow`.
fn slab_button<K: Into<pxui::Key>>(ui: &mut Ui, key: K, text: &str, filled: bool, label: Label, grow: bool) -> bool {
    const EDGE: States = States::of(Look::NONE.border(kit::ink(kit::ON_SIGNAL), 2.0)).hover(Look::NONE.fill(kit::ink(kit::SLAB_PRESS)).border(kit::ink(kit::ON_SIGNAL), 2.0));
    const INKED: States = States::of(Look::NONE.fill(kit::ink(kit::ON_SIGNAL))).hover(Look::NONE.fill(kit::ink(kit::ON_SIGNAL)).opacity(0.85));
    let node = Node::row().w(if grow { Size::Grow } else { Size::Fit }).h_px(*CTL).pad_x(if filled { S[5] } else { S[5] + 2.0 }).align(Align::Center).justify(Justify::Center);
    let press = ui.pressable(key, node.role(Role::Button), &Pressable::DEFAULT.look(if filled { &INKED } else { &EDGE }), |ui, _| { ui.label(text, label.color(if filled { kit::SIGNAL } else { kit::ON_SIGNAL })); });
    ui.a11y_name(&press.handle, text);
    press.clicked
}

/// A one-line answer on the slab. Returns whether Enter was pressed in it.
fn slab_line(ui: &mut Ui, name: &str, placeholder: &str, value: &mut String) -> bool {
    let ink = kit::ink(kit::ON_SIGNAL);
    let prose = pxui::ProseArea { body: BODY.color(kit::ON_SIGNAL), name, placeholder, placeholder_ink: ink, caret_ink: ink, menu_input: ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE), ..pxui::ProseArea::DEFAULT };
    let pad = (*CTL - 2.0 - 20.3) / 2.0;
    let field = ui.text_area_prose("answer", value, Node::column().w(Size::Grow).h_px(*CTL).padding(Edges::new(S[2], pad, S[2], pad + 2.0)), &prose).expect("the field is laid out");
    let (changed, focused, handle) = (field.changed.map(|text| text.replace(['\r', '\n'], " ")), field.response.focused, field.response.handle);
    if let Some(text) = changed { *value = text; }
    ui.canvas_over(&handle, move |paint, rect| paint.fill(Rect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0), Fill::new(ink)));
    focused && ui.key_pressed(pxui::KeyCode::Enter, pxui::Mods::NONE)
}
