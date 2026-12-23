//! The Agents list and the Crew page (web `threads/thread-list.tsx`, `crew/sheet.tsx`), and what a right click and a deletion ask on every
//! Agents screen.
use app_core::text::Text;
use smallvec::SmallVec;
use super::face::{face, Mood};
use super::{clipped, Action, Agent, Confirming, Crew, Thread};
use crate::kit::{self, Answer, BODY, CTL, LIST_PAD, LIST_W, META, S, TEXT, TEXT2, WASH};
use crate::shell::build_list::press_point;
use crate::Route;
use app_core::store::Store;
use app_core::time::{now_ms, short_age, utc_time_ms};
use pxui::theme::{Look, States};
use pxui::ui::{key_of, Align, Edges, Justify, Node, Size};
use pxui::{Handle, MenuItem, Pressable, Role, Ui};

/// What the open menu acts on.
pub(super) enum MenuOf {
    Thread(Box<str>),
    Agent(Box<str>),
    Wake(Box<str>),
}

/// A face's mood, `Found` for `hold` seconds after its work ends. `node` remembers it.
pub(super) fn landing(ui: &mut Ui, node: &Handle, mood: Mood, hold: f64) -> Mood {
    let now = (ui.now() * 1000.0) as i64 + 2;
    // 0 at rest, 1 at work, else when the work ended.
    let was = ui.state(node, 0);
    let next = match mood {
        Mood::Thinking | Mood::Searching | Mood::Found => 1,
        Mood::Idle if was == 1 => now,
        Mood::Idle if was > 1 && ((now - was) as f64) < hold * 1000.0 => was,
        _ => 0,
    };
    if next != was { ui.set_state(node, next); }
    if next <= 1 { return mood; }
    ui.repaint_after(hold - (now - next) as f64 / 1000.0);
    Mood::Found
}

impl Crew {
    /// What the thread's active face acts out, and whose face that is.
    fn activity<'a>(&'a self, store: &Store, thread: &'a Thread) -> (Mood, Option<&'a str>, u32) {
        let running = thread.builds.iter().filter(|build| store.sessions.iter().any(|row| row.id == build.session && row.conversation_state.as_ref() == "working"));
        let (busy, builder) = running.fold((0, None), |(count, _), build| (count + 1, Some(build.agent_id.as_ref())));
        let builds = busy.max(thread.working_builds);
        let step = thread.activity.as_ref().filter(|turn| !turn.done).and_then(|turn| turn.step.as_deref());
        if thread.needs_you {
            (Mood::Needs, Some(if thread.asking_agent.is_empty() { &thread.lead } else { &thread.asking_agent }), builds)
        } else if thread.working || builds > 0 {
            let mood = step.filter(|_| thread.working).map_or(Mood::Thinking, Mood::of_step);
            (mood, builder.or(Some(thread.working_agent.as_ref()).filter(|_| thread.working)), builds)
        } else {
            (match thread.last_turn.as_ref() { "failed" => Mood::Failed, "interrupted" => Mood::Stopped, _ => Mood::Idle }, None, 0)
        }
    }

    /// The faces of a thread's members: one, or two that share the slot with the active one in front.
    fn faces(&self, ui: &mut Ui, thread: &Thread, active: Option<&str>, mood: Mood) -> Mood {
        let phone = kit::phone();
        let slot = if phone { 52.0 } else { 44.0 };
        let mut members = self.agents.iter().chain(&self.retired).filter(|agent| thread.members.contains(&agent.id));
        let lead = members.clone().find(|agent| Some(agent.id.as_ref()) == active).or_else(|| members.clone().next());
        let other = members.find(|agent| lead.is_some_and(|lead| lead.id != agent.id));
        let size = if other.is_none() { slot } else if phone { 36.0 } else { 31.0 };
        let mut shown = mood;
        ui.stack(Node::stack().w_px(slot).h_px(slot), |ui| {
            let memory = ui.node("landing", Node::DEFAULT.w_px(0.0));
            shown = landing(ui, &memory, mood, 2.4);
            if let Some(other) = other {
                ui.column(Node::column().w(Size::Fit).at(slot - size, slot - size), |ui| { face(ui, "other", &other.look, &other.name, size, Mood::Idle); });
            }
            if let Some(lead) = lead { ui.column(Node::column().w(Size::Fit).at(0.0, 0.0), |ui| { face(ui, "lead", &lead.look, &lead.name, size, shown); }); }
        });
        shown
    }

    fn draw_row(&self, ui: &mut Ui, store: &Store, thread: &Thread, selected: bool, now: u64) -> pxui::Response {
        let phone = kit::phone();
        let (mood, active, builds) = self.activity(store, thread);
        let (h, pad) = if phone { (72.0, *LIST_PAD) } else { (60.0, *LIST_PAD) };
        let mut landed = false;
        let node = Node::row().w(Size::Grow).h_px(h).pad_x(pad).gap(S[3]).align(Align::Center);
        let held = matches!(&self.menu, Some((MenuOf::Thread(id), _)) if *id == thread.id);
        let row = ui.pressable("open-thread", node.role(Role::Link), &Pressable::DEFAULT.look(if held { &HELD } else { &WASH }).selected(selected), |ui, _| {
            landed = self.faces(ui, thread, active, mood) == Mood::Found && !thread.working && builds == 0;
            let width = if phone { ui.content_rect().w } else { LIST_W } - 2.0 * pad - S[3] - if phone { 52.0 } else { 44.0 };
            let step = thread.activity.as_ref().filter(|turn| !turn.done).and_then(|turn| turn.step.as_deref());
            let author = thread.last_author.as_deref().and_then(|id| if id.is_empty() { Some("You") } else { self.agent(id).map(|agent| agent.name.as_ref()) });
            let actor = active.and_then(|id| self.agent(id)).map(|agent| agent.name.as_ref()).or(author)
                .or_else(|| self.agent(&thread.lead).map(|agent| agent.name.as_ref())).unwrap_or("You");
            let age = utc_time_ms(&thread.updated_at).map(|at| now.saturating_sub(at) / 30_000);
            let failed = mood == Mood::Failed;
            let weight = if thread.needs_you { 700 } else if selected { 650 } else { 500 };
            let shows = (thread.title(), actor, step, thread.last_message.as_ref(), (mood, builds, landed, weight), age, width.to_bits());
            ui.view_of("words", &shows, |ui| {
                ui.column(Node::column().w(Size::Grow).h_px(h).justify(Justify::Center), |ui| {
                    ui.label(thread.title(), BODY.weight(weight).line_height(20.0).grow().ellipsis());
                    let words = |ui: &mut Ui| { ui.row(Node::row().w(Size::Grow).gap(S[1]), |ui| {
                        let meta = META.line_height(17.0);
                        let age = utc_time_ms(&thread.updated_at).map(|at| format!("· {}", short_age(at, now)));
                        let age_w = age.as_ref().map_or(0.0, |age| ui.text_service().width(age, meta, None).unwrap_or(0.0) + S[1]);
                        let status = match mood {
                            Mood::Needs => "asks you".into(),
                            _ if builds > 0 => format!("working on {builds} {}", if builds == 1 { "build" } else { "builds" }),
                            _ if thread.working => step.unwrap_or("working").to_owned(),
                            Mood::Failed => String::new(),
                            Mood::Stopped => "stopped".into(),
                            _ => thread.last_message.replace('\n', " "),
                        };
                        let text = if failed { format!("{actor} · failed") } else if status.is_empty() { actor.to_owned() } else { format!("{actor} · {status}") };
                        let style = if landed { meta.weight(650).color(TEXT) } else { meta };
                        let label = clipped(ui, &text, style, width - age_w);
                        if failed { let _ = ui.text_line_box(&label, &text, style, &[pxui::TextSpan::new((text.len() - "failed".len()) as u32, text.len() as u32).color(kit::ink(kit::DANGER))]); }
                        if let Some(age) = &age { ui.label(age, meta); }
                    }); };
                    // A finished thread casts its news in along the line.
                    ui.row(Node::row().w(Size::Grow), |ui| if landed { crate::motion::arrive(ui, "landed", crate::motion::Move::Fill, 0.0, words); } else { words(ui) });
                });
            });
        });
        if thread.needs_you { kit::left_bar(ui, &row.handle, 6.0, kit::SIGNAL, 2.0); } else if selected { kit::left_bar(ui, &row.handle, 3.0, TEXT, 2.0); }
        ui.a11y_name(&row.handle, thread.title());
        row
    }

    /// The threads, those that ask first, then the newest.
    pub(crate) fn draw_threads(&mut self, ui: &mut Ui, store: &Store, route: &Route) -> Option<Route> {
        let (mut next, mut menu) = (None, None);
        let filtered = self.find.as_deref().is_some_and(|find| !find.trim().is_empty());
        let count = if filtered { self.thread_matches.len() } else { self.threads.len() };
        if filtered && count == 0 {
            ui.row(kit::FIT.pad_x(*LIST_PAD).pad_y(S[4]), |ui| { ui.label("No thread matches.", BODY.color(TEXT2)); });
        }
        let row = |index: usize| &self.threads[if filtered { self.thread_matches[index] } else { index }];
        let open = if let Route::Thread { id, .. } = route { Some(id) } else { None };
        let now = now_ms();
        if count > 0 { ui.repaint_after(60.0); }
        let row_h = if kit::phone() { 72.0 } else { 60.0 };
        let mut motion = std::mem::take(&mut self.motion);
        motion.sync(ui.now(), self.shown, (0..count).map(|index| (key_of(0, &row(index).id) as u64, index as f32 * row_h)));
        let mut first = None;
        ui.list("crew-threads", count, row_h, &|index| key_of(0, &row(index).id), |ui, index| {
            let thread = row(index);
            let mut link = None;
            let view = crate::motion::group(ui, "row", |ui| link = Some(self.draw_row(ui, store, thread, open == Some(&thread.id), now)));
            motion.draw(ui, &view, key_of(0, &thread.id) as u64, index - *first.get_or_insert(index));
            let link = link.expect("a view runs its content");
            if link.secondary || ui.gesture(&link.handle, &pxui::GestureOpts::DEFAULT.long_press()).long_pressed {
                menu = Some((MenuOf::Thread(thread.id.clone()), press_point(ui, &link.handle)));
            } else if link.clicked {
                next = Some(Route::Thread { id: thread.id.clone(), context: None });
            }
        });
        self.motion = motion;
        if menu.is_some() { self.menu = menu; }
        let chosen = self.draw_menu(ui);
        self.draw_confirm(ui, true).or(chosen).or(next)
    }

    /// The Crew page: every agent, and New agent.
    pub(super) fn draw_sheet(&mut self, ui: &mut Ui, saved: Option<&str>) -> Option<Route> {
        let (mut next, mut menu) = (None, None);
        kit::page(ui, "crew-pane", |ui| {
            ui.row(Node::row().w(Size::Grow).justify(Justify::SpaceBetween).align(Align::Center).gap(S[3]).padding(Edges::ZERO.b(S[4])), |ui| {
                kit::headline(ui, "Crew", false);
                if primary(ui, "create-agent", "New agent", false).clicked { next = Some(Route::CrewEdit { id: "new".into() }); }
            });
            if self.agents.is_empty() { ui.label("No agents yet.", *META); }
            for agent in &self.agents {
                let mut link = None;
                ui.id(key_of(0, &agent.id), |ui| link = Some(agent_row(ui, agent, saved == Some(agent.id.as_ref()), matches!(&self.menu, Some((MenuOf::Agent(id), _)) if *id == agent.id))));
                let Some(link) = link else { continue };
                if link.secondary { menu = Some((MenuOf::Agent(agent.id.clone()), press_point(ui, &link.handle))); }
                if link.clicked { next = Some(Route::CrewAgent { id: agent.id.clone(), oauth_login: None }); }
            }
        });
        if menu.is_some() { self.menu = menu; }
        next
    }

    /// The menu a right click opened on a thread, an agent or a trigger.
    pub(super) fn draw_menu(&mut self, ui: &mut Ui) -> Option<Route> {
        let (of, at) = self.menu.as_ref()?;
        let at = *at;
        let mut route = None;
        // The gateway accepts at most 64 members per thread.
        let mut items = [MenuItem::new(""); 68];
        let chosen = match of {
            MenuOf::Thread(id) => {
                let Some(thread) = self.threads.iter().find(|row| row.id == *id) else {
                    self.menu = None;
                    return None;
                };
                let members: SmallVec<[_; 16]> = thread.members.iter().take(64).filter_map(|id| self.agents.iter().find(|agent| agent.id == *id)).collect();
                let names: SmallVec<[Text; 8]> = members.iter().map(|agent| if thread.members.len() == 1 { "Agent settings…".into() } else { text!("{} settings…", agent.name) }).collect();
                items[0] = MenuItem::new("Open thread").id(-2);
                items[1] = MenuItem::new("Copy link").id(-3);
                for (index, name) in names.iter().enumerate() { items[2 + index] = MenuItem::new(name).id(index as i64); }
                let last = 3 + names.len();
                items[last] = MenuItem::new("Delete thread…").id(-1).danger().disabled(self.deleting.is_some() || self.thread_unavailable(id).is_some());
                let menu = kit::menu(ui, "crew-menu", at, "Thread actions and agent settings", &items[..=last]);
                match menu.chosen_id {
                    Some(-3) => { let _ = ui.request_clipboard_write(&format!("agentpack://agents/t/{id}")); }
                    Some(-2) => route = Some(Route::Thread { id: id.clone(), context: None }),
                    Some(-1) => self.confirming = Some(Confirming::Thread(id.clone())),
                    Some(index) => route = members.get(index as usize).map(|agent| Route::CrewEdit { id: agent.id.clone() }),
                    None => {}
                }
                menu.dismissed || menu.chosen.is_some()
            }
            MenuOf::Agent(id) => {
                let name = self.agent(id).map(|agent| format!("New thread with {}", agent.name)).unwrap_or_default();
                let menu = kit::menu(ui, "crew-menu", at, "Agent actions", &[MenuItem::new("Open agent").id(0), MenuItem::new(&name).id(1)]);
                match menu.chosen_id {
                    Some(0) => route = Some(Route::CrewAgent { id: id.clone(), oauth_login: None }),
                    Some(_) => route = Some(Route::NewThread { with: Some(id.clone()) }),
                    None => {}
                }
                menu.dismissed || menu.chosen.is_some()
            }
            MenuOf::Wake(id) => {
                let menu = kit::menu(ui, "crew-menu", at, "Trigger actions", &[MenuItem::new("Edit trigger…").id(0), MenuItem::new("Add trigger…").id(1), MenuItem::new(""), MenuItem::new("Delete trigger…").id(2).danger()]);
                let wake = self.wakes.iter().flatten().find(|wake| wake.id == *id);
                match (menu.chosen_id, wake) {
                    (Some(0), Some(wake)) => self.wake_draft = Some(super::wakes::edit(wake)),
                    (Some(1), Some(wake)) => self.wake_draft = Some(super::wakes::add(&wake.agent_id, &wake.thread_id)),
                    (Some(2), Some(wake)) => self.confirming = Some(Confirming::Wake(wake.id.clone(), wake.rev)),
                    _ => {}
                }
                menu.dismissed || menu.chosen.is_some()
            }
        };
        if chosen { self.menu = None; }
        route
    }

    /// The question before something is deleted. A desktop draws it over the list, a phone over the page it is on.
    pub(super) fn draw_confirm(&mut self, ui: &mut Ui, list: bool) -> Option<Route> {
        if !list && !kit::phone() { return None; }
        let (title, body) = match self.confirming.as_ref()? {
            Confirming::Thread(id) => {
                let title = self.threads.iter().find(|row| row.id == *id).map_or("", |row| row.title.as_ref());
                (format!("Delete {}?", if title.is_empty() { "this thread" } else { title }), "Running replies stop and the thread leaves your list.")
            }
            Confirming::Wake(..) => ("Delete this trigger?".into(), "Its schedule stops. Earlier runs stay in the thread."),
            Confirming::Agent(id) => (format!("Delete {}?", self.name(id)), "Its history stays available. It can no longer join turns or run triggers."),
        };
        match kit::confirm(ui, "crew-confirm", &title, body, "Delete", true) {
            Answer::Open => return None,
            Answer::Cancelled => self.confirming = None,
            Answer::Confirmed => match self.confirming.take()? {
                Confirming::Thread(id) => self.action = Some(Action::DeleteThread(id)),
                Confirming::Wake(id, rev) => self.action = Some(Action::DeleteWake(id, rev)),
                Confirming::Agent(id) => {
                    self.action = Some(Action::RetireAgent(id));
                    return Some(Route::Crew { saved: None });
                }
            },
        }
        None
    }
}

/// The wash of a row just saved, or whose menu is open.
const HELD: States = States::of(Look::NONE.fill(kit::ink(kit::PRESS)));

fn agent_row(ui: &mut Ui, agent: &Agent, saved: bool, held: bool) -> pxui::Response {
    let node = Node::row().w(Size::Grow).h_px(56.0).padding(Edges::new(3.0 + S[3], 0.0, S[3], 0.0)).gap(S[3]).align(Align::Center);
    let link = ui.pressable("open-agent", node.role(Role::Link), &Pressable::DEFAULT.look(if saved || held { &HELD } else { &WASH }).selected(saved), |ui, _| {
        face(ui, "face", &agent.look, "", 32.0, Mood::Idle);
        ui.column(Node::column().w(Size::Grow), |ui| {
            ui.label(&agent.name, BODY.weight(650).grow().ellipsis());
            ui.label(&agent.job, META.grow().ellipsis());
        });
    });
    if saved { kit::left_bar(ui, &link.handle, 3.0, TEXT, 0.0); }
    ui.a11y_name(&link.handle, &agent.name);
    link
}

/// The one filled action of a page (web galley `primary`): 12 px in, 14/650.
pub(super) fn primary(ui: &mut Ui, key: &'static str, text: &str, dim: bool) -> pxui::Response {
    const FILLED: States = States::of(Look::NONE.fill(kit::ink(TEXT)));
    const DIM: States = States::of(Look::NONE.fill(kit::ink(TEXT)).opacity(0.4));
    let press = ui.pressable(key, kit::FIT.role(Role::Button).h_px(*CTL).pad_x(S[4]).align(Align::Center), &Pressable::DEFAULT.look(if dim { &DIM } else { &FILLED }), |ui, _| {
        ui.label(text, BODY.weight(650).color(kit::BG));
    });
    ui.a11y_name(&press.handle, text);
    press
}
