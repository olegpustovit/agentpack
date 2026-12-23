//! The line over an open session: its name and place on the left, its actions on the right (web `StickyHead`, `ChatActionsMenu`).
pub use super::build_list::{harness_name, machine_name, session_label};
use app_core::text::Text;
use super::{palette::session_route, session_tools::GitItem, visibility, ListSwitch, Shell};
use super::build_list::Glyph;
use crate::chat::Reference;
use crate::kit::{self, quiet, text_button, word, BODY, CTL, META, S, SMALL, TEXT};
use crate::{Route, SessionQuery};
use app_core::readers::session_actions::SessionChange;
use app_core::store::{SessionRow, Store};
use pxui::ui::{Flags, MenuItem, Node, Size};
use pxui::{Rect, Ui};
use smallvec::SmallVec;
use std::fmt::Write;

/// What the host knows of the open chat, shown in its header and details panel.
#[derive(Default)]
pub struct ChatHead {
    /// "2 files changed", empty while the chat has no edits.
    pub changed: Box<str>,
    /// A turn is running and can be stopped.
    pub working: bool,
    pub details: bool,
    /// Helpers at work, and all of them.
    pub helpers: (u16, u16),
    /// The person asked where the helpers are.
    pub show_helpers: bool,
    /// The title of the open subagent.
    pub subagent: Box<str>,
    /// The person pressed Stop.
    pub stop: bool,
    /// "2 hours ago" while the machine does not answer.
    pub last_seen: Box<str>,
    /// The person asked for the offline machine again.
    pub retry: bool,
    /// The worker cannot save the history now.
    pub unsaved: bool,
    subject: Box<str>,
    place: Text,
    menu: Option<Rect>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Rename,
    Move,
    Review,
    Terminal,
    Details,
    Origin,
    Close,
    Git(GitItem),
}

impl Shell {
    pub(super) fn session_head(&mut self, ui: &mut Ui, store: &Store, row: &SessionRow) -> bool {
        let head = &mut self.head;
        let shown = (head.menu.is_some(), head.details);
        if head.subject != row.id {
            head.subject = row.id.clone();
            head.menu = None;
        }
        head.place = place(store, row);
        if !row.reachable {
            head.place = machine_name(store, row).into();
            if !head.last_seen.is_empty() && !store.offline() { let _ = write!(head.place, " · Last seen {}", head.last_seen); }
        }
        if !self.session_tools.branch().is_empty() { let _ = write!(head.place, " · {}", self.session_tools.branch()); }
        let (subagent, writable) = match &self.route {
            Route::Session { filters, .. } => (filters.sub.is_some(), row.reachable && row.archived_at.is_none() && row.closed_at.is_none()),
            _ => (false, false),
        };
        let mut next = None;
        let (mut review, mut close) = (false, false);
        let mut toggle = false;
        let mut open = None;
        let mut context = None;
        let mut reopen = false;
        let mut back = false;
        let root = if subagent { None } else { self.build.root_of(store, row) };
        if head.unsaved {
            let line = ui.row(Node::row().w(Size::Grow).pad_x(*kit::MARGIN).pad_y(S[3]), |ui| { ui.label("Not saving chat history · retrying", META.color(kit::DANGER)); });
            ui.set_role(&line, pxui::Role::StatusBar, pxui::A11yStates::NONE);
        }
        let bar = ui.row(Node::row().w(Size::Grow), |ui| {
            back = kit::sticky_head(ui, "session-head", if subagent { "" } else { "Back to Build" }, |ui| {
                ui.row(Node::row().w(Size::Grow).h(Size::Grow).align(pxui::ui::Align::Center).gap(S[3]), |ui| {
                    let title = session_label(row);
                    if subagent {
                        let text = if kit::phone() { "‹".into() } else { format!("‹ {title}") };
                        let back = quiet(ui, "parent", &text);
                        ui.a11y_name(&back.handle, "Back to the conversation");
                        if back.clicked { next = Some(route(row, SessionQuery { sub: None, ..query(&self.route) })); }
                    }
                    ui.label(if subagent { &head.subagent } else { &title }, BODY.weight(650).ellipsis().role(pxui::Role::Heading));
                    if !kit::phone() { ui.row(kit::FIT.shrink(3.0), |ui| { ui.label(&head.place, META.ellipsis()); }); }
                    if let Some((root, title)) = &root {
                        let text = format!("from {title}");
                        let from = kit::press(ui, "root", &text, kit::FIT.h_px(*CTL).align(pxui::ui::Align::Center).shrink(2.0), &pxui::Pressable::DEFAULT, |ui, state| {
                            ui.label(&text, SMALL.weight(500).color(if state.hovered { TEXT } else { kit::TEXT2 }).ellipsis());
                        });
                        if from.clicked { next = Some(route(root, query(&self.route))); }
                    }
                    if let Some((thread, origin)) = self.crew.build_origin(&row.id).filter(|_| !kit::phone()) {
                        if text_button(ui, "source-crew-thread", &origin.label, META.weight(700).color(TEXT), TEXT, *CTL, true).clicked {
                            next = Some(Route::Thread { id: thread.id.clone(), context: None });
                        }
                    }
                    if row.archived_at.is_some() {
                        ui.label("In History · read-only", *META);
                    } else if !row.reachable && store.offline() {
                        ui.label("This machine is offline · saved history", META.ellipsis());
                    } else if !row.reachable {
                        let seen = if head.last_seen.is_empty() { "" } else { " · last seen " };
                        ui.label(&format!("Offline · saved history{seen}{}", head.last_seen), META.ellipsis());
                        head.retry |= word(ui, "retry-offline", "Retry").clicked;
                    } else if row.closed_at.is_some() {
                        reopen = word(ui, "reopen", "Closed · reopen").clicked;
                    }
                });
                if head.working && !subagent && word(ui, "stop", "Stop").clicked { head.stop = true; }
                if !subagent {
                    if !head.changed.is_empty() && !kit::phone() && word(ui, "changed", &head.changed).clicked { review = true; }
                    let (working, all) = head.helpers;
                    if all > 0 {
                        let count = if working > 0 { working } else { all };
                        let text = format!("{count} helper{}{}", if count == 1 { "" } else { "s" }, if working > 0 && !kit::phone() { " working" } else { "" });
                        if word(ui, "helpers", &text).clicked { head.show_helpers = true; }
                    }
                    for (index, link) in self.session_tools.links().iter().enumerate() {
                        if word(ui, pxui::ui::int_key(index as i64, 1), if kit::phone() { &link.name } else { &link.label }).clicked { open = Some(link.url.clone()); }
                    }
                    if writable && !kit::phone() {
                        let open = self.terminal.open();
                        let looks = if open { const { &pxui::ui::States::of(pxui::ui::Look::NONE.fill(kit::ink(kit::PRESS))) } } else { &kit::WASH };
                        toggle = kit::press(ui, "terminal", "Terminal", kit::FIT.h_px(*CTL).align(pxui::ui::Align::Center), &pxui::Pressable::DEFAULT.look(looks).selected(open), |ui, state| {
                            ui.label("Terminal", SMALL.weight(500).color(if open || state.hovered { TEXT } else { kit::TEXT2 }));
                        }).clicked;
                    }
                    let more = word(ui, "more", "More");
                    ui.a11y_name(&more.handle, "Chat actions");
                    if more.clicked { head.menu = if head.menu.is_some() { None } else { Some(ui.rect(&more.handle)) }; }
                }
            });
        });
        let signal = ui.signal(&bar);
        if pxui::ui::context_clicked(&signal) { context = Some(pxui::Point::new(signal.release_point.0, signal.release_point.1)); }

        if let Some(anchor) = head.menu {
            let mut rows = SmallVec::<[_; 16]>::new();
            if row.archived_at.is_none() && row.conversation_state.as_ref() != "starting" { rows.push((Item::Rename, MenuItem::new("Rename"))); }
            if SessionChange::can_move(row) { rows.push((Item::Move, MenuItem::new("Move to…"))); }
            if !head.changed.is_empty() { rows.push((Item::Review, MenuItem::new("Review changes"))); }
            if writable {
                rows.push((Item::Terminal, MenuItem::new(if self.terminal.open() { "Hide terminal" } else { "Terminal" }).shortcut(if kit::phone() { "" } else { "⌘J" })));
            }
            rows.push((Item::Details, MenuItem::new(if head.details { "Hide details" } else { "Details" })));
            let origin = self.crew.build_origin(&row.id).filter(|_| kit::phone());
            if let Some((_, origin)) = &origin { rows.push((Item::Origin, MenuItem::new(&origin.label))); }
            if writable { rows.push((Item::Close, MenuItem::new("Close chat"))); }
            rows.extend(self.session_tools.menu().map(|(item, text, enabled)| (Item::Git(item), MenuItem::new(text).disabled(!enabled))));
            let items: SmallVec<[_; 16]> = rows.iter().map(|(_, item)| *item).collect();
            let menu = kit::menu_under(ui, "chat-actions", anchor, true, "Chat actions", &items);
            if menu.dismissed || menu.chosen.is_some() { head.menu = None; }
            let chosen = menu.chosen.map(|index| rows[index].0);
            drop((rows, items));
            match chosen {
                Some(Item::Rename) => self.build.begin_rename(row),
                Some(Item::Move) => self.row_menu.move_sheet(row),
                Some(Item::Review) => review = true,
                Some(Item::Terminal) => toggle = true,
                Some(Item::Details) => head.details = !head.details,
                Some(Item::Origin) => next = origin.map(|(thread, _)| Route::Thread { id: thread.id.clone(), context: None }),
                Some(Item::Close) => close = true,
                Some(Item::Git(item)) => self.session_tools.choose(item),
                None => {}
            }
        }
        let dirty = back || head.stop || head.retry || head.show_helpers || toggle || open.is_some() || reopen || close || context.is_some() || review || next.is_some() || shown != (head.menu.is_some(), head.details);
        if toggle { self.terminal.command(false); }
        if back { self.compact_back(); }
        if let Some(url) = open { self.session_tools.open(url); }
        if close { self.close(store, row); }
        if reopen { self.visibility.queue(vec![visibility::Change::from_row(row, false)]); }
        if let Some(at) = context { self.row_menu.open(row, super::build_list::MenuAt::Point(at)); }
        if review { next = Some(route(row, SessionQuery { review: true, file: None, ..query(&self.route) })); }
        if let Some(next) = next {
            if matches!(next, Route::Thread { .. }) { self.list = ListSwitch::Agents; }
            self.navigate(next);
        }
        dirty
    }
}

impl Shell {
    /// The details panel: changed files, then the branch.
    pub(super) fn session_details(&mut self, ui: &mut Ui, node: Node, chat: &mut Option<&mut dyn FnMut(&mut Ui, &Route, super::ChatPart<'_>)>) -> bool {
        let mut dirty = false;
        let node = node.look(pxui::ui::Look::NONE.fill(kit::ink(kit::SURFACE))).flags(crate::chat::CONTEXT_HIT.or(Flags::SCROLL).or(Flags::CLIP).or(Flags::OVER_THUMB));
        ui.id("details", |ui| { ui.column(node, |ui| {
            ui.row(Node::row().w(Size::Grow).padding(pxui::ui::Edges::new(S[4], 0.0, S[4], S[1])).justify(pxui::ui::Justify::End), |ui| {
                if word(ui, "hide-details", "Hide details").clicked {
                    self.head.details = false;
                    dirty = true;
                }
            });
            if let Some(draw) = chat.as_mut() { draw(ui, &self.route, super::ChatPart::Changes); }
            dirty |= self.session_tools.draw_branch(ui);
            dirty |= self.session_tools.draw_commits(ui);
        }); });
        dirty
    }
}

/// The project of a session, and its machine when that is another one.
pub(super) fn place(store: &Store, row: &SessionRow) -> Text {
    let project = app_core::readers::session_actions::basename(row.worktree_of.as_deref().unwrap_or(&row.directory));
    match store.gateways.iter().find(|peer| peer.id == row.node_id).filter(|peer| store.status.as_ref().is_none_or(|status| status.node_name.as_ref() != Some(&peer.name))) {
        Some(peer) => text!("{project} · {}", peer.name),
        None => project.into(),
    }
}

/// What @ offers in a chat: the agents, then the listed sessions, those that need the person or work first and the newest of each.
pub fn references(store: &Store, crew: &crate::crew::Crew) -> Vec<Reference> {
    let now = app_core::time::now_ms();
    let mut sessions: Vec<_> = store.sessions.iter().filter(|row| row.closed_at.is_none() && row.archived_at.is_none()).map(|row| {
        let (rank, word) = match super::build_list::glyph(store, row, now) { Glyph::NeedsYou => (0, "needs you · "), Glyph::Running => (1, "working · "), _ => (2, "") };
        let at = row.last_event_at.as_deref().or(row.last_used.as_deref()).or(row.started_at.as_deref()).unwrap_or_default();
        (rank, std::cmp::Reverse(at), row, word)
    }).collect();
    sessions.sort_by_key(|&(rank, at, row, _)| (rank, at, &row.id));
    let agents = crew.agents.iter().map(|agent| Reference { value: format!("@{}", agent.name).into(), label: format!("@{}", agent.name).into(), detail: "".into() });
    agents.chain(sessions.into_iter().map(|(_, _, row, word)| {
        let label = session_label(row);
        let words = label.split(|c: char| "[]@".contains(c) || c.is_whitespace()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
        let project = app_core::readers::session_actions::basename(row.worktree_of.as_deref().unwrap_or(&row.directory));
        Reference {
            value: format!("[{}](/sessions/{}/{})", if words.is_empty() { &row.id } else { words.as_str() }, row.node_id, row.id).into(),
            detail: format!("{word}{project} · {}", machine_name(store, row)).into(),
            label: label.into(),
        }
    })).collect()
}

fn query(route: &Route) -> SessionQuery {
    if let Route::Session { filters, .. } = route { filters.clone() } else { SessionQuery::default() }
}

fn route(row: &SessionRow, filters: SessionQuery) -> Route {
    match session_route(row) {
        Route::Session { machine, id, .. } => Route::Session { machine, id, filters },
        other => other,
    }
}
