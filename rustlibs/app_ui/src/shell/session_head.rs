//! The line over an open session: its name and place on the left, its actions on the right (web `StickyHead`, `ChatActionsMenu`).
pub use super::build_list::{harness_name, machine_name, session_label};
use super::{palette::session_route, session_tools::GitItem, visibility, ListSwitch, Shell};
use crate::kit::{self, quiet, text_button, word, BODY, CTL, META, S, SMALL, TEXT};
use crate::{Route, SessionQuery};
use app_core::readers::session_actions::SessionChange;
use app_core::store::{SessionRow, Store};
use pxui::ui::{Flags, MenuItem, Node, Size};
use pxui::{Rect, Ui};
use std::fmt::Write;

/// What the host knows of the open chat, shown in its header and details panel.
#[derive(Default)]
pub struct ChatHead {
    /// "2 files changed", empty while the chat has no edits.
    pub changed: Box<str>,
    /// A turn is running and can be stopped.
    pub working: bool,
    pub details: bool,
    /// The person pressed Stop.
    pub stop: bool,
    subject: Box<str>,
    place: String,
    menu: Option<Rect>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Rename,
    Move,
    Review,
    Terminal,
    Details,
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
        if !self.session_tools.branch().is_empty() { let _ = write!(head.place, " · {}", self.session_tools.branch()); }
        let (subagent, writable) = match &self.route {
            Route::Session { filters, .. } => (filters.sub.is_some(), row.reachable && row.archived_at.is_none() && row.closed_at.is_none()),
            _ => (false, false),
        };
        let mut next = None;
        let mut review = false;
        let mut toggle = false;
        let mut open = None;
        let mut context = None;
        let mut reopen = false;
        let bar = ui.row(Node::row().w(Size::Grow), |ui| {
            kit::sticky_head(ui, "session-head", "", |ui| {
                ui.row(Node::row().w(Size::Grow).h(Size::Grow).align(pxui::ui::Align::Center).gap(S[3]), |ui| {
                    if subagent && quiet(ui, "parent", "‹ Back").clicked {
                        next = Some(route(row, SessionQuery { sub: None, ..query(&self.route) }));
                    }
                    ui.label(&session_label(row), BODY.weight(650).ellipsis().role(pxui::Role::Heading));
                    ui.label(&head.place, META.grow().ellipsis());
                    if let Some((thread, origin)) = self.crew.build_origin(&row.id) {
                        if text_button(ui, "source-crew-thread", &origin.label, META.weight(700).color(TEXT), TEXT, *CTL, true).clicked {
                            next = Some(Route::Thread { id: thread.id.clone(), context: None });
                        }
                    }
                    if row.archived_at.is_some() {
                        ui.label("In History · read-only", *META);
                    } else if !row.reachable {
                        ui.label("Offline · saved history", META.ellipsis());
                    } else if row.closed_at.is_some() {
                        reopen = word(ui, "reopen", "Closed · reopen").clicked;
                    }
                });
                if head.working && !subagent && word(ui, "stop", "Stop").clicked { head.stop = true; }
                if !subagent {
                    if !head.changed.is_empty() && word(ui, "changed", &head.changed).clicked { review = true; }
                    for (index, link) in self.session_tools.links().iter().enumerate() {
                        if word(ui, pxui::ui::int_key(index as i64, 1), &link.label).clicked { open = Some(link.url.clone()); }
                    }
                    if writable {
                        toggle = text_button(ui, "terminal", "Terminal", SMALL.weight(500).color(if self.terminal.open() { TEXT } else { kit::TEXT2 }), TEXT, *CTL, true).clicked;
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
            let mut rows = Vec::with_capacity(8);
            if row.archived_at.is_none() && row.conversation_state.as_ref() != "starting" { rows.push((Item::Rename, MenuItem::new("Rename"))); }
            if SessionChange::can_move(row) { rows.push((Item::Move, MenuItem::new("Move to…"))); }
            if !head.changed.is_empty() { rows.push((Item::Review, MenuItem::new("Review changes"))); }
            if writable {
                rows.push((Item::Terminal, MenuItem::new(if self.terminal.open() { "Hide terminal" } else { "Terminal" }).shortcut("⌘J")));
            }
            rows.push((Item::Details, MenuItem::new(if head.details { "Hide details" } else { "Details" })));
            if writable { rows.push((Item::Close, MenuItem::new("Close chat"))); }
            rows.extend(self.session_tools.menu().map(|(item, text, enabled)| (Item::Git(item), MenuItem::new(text).disabled(!enabled))));
            let items: Vec<_> = rows.iter().map(|(_, item)| *item).collect();
            let menu = kit::menu_under(ui, "chat-actions", anchor, true, "Chat actions", &items);
            if menu.dismissed || menu.chosen.is_some() { head.menu = None; }
            match menu.chosen.map(|index| rows[index].0) {
                Some(Item::Rename) => self.build.begin_rename(row),
                Some(Item::Move) => self.row_menu.move_sheet(row),
                Some(Item::Review) => review = true,
                Some(Item::Terminal) => toggle = true,
                Some(Item::Details) => head.details = !head.details,
                Some(Item::Close) => if let Some(change) = self.row_menu.close(store, row) { self.visibility.queue(change); },
                Some(Item::Git(item)) => self.session_tools.choose(item),
                None => {}
            }
        }
        let dirty = head.stop || toggle || open.is_some() || reopen || context.is_some() || review || next.is_some() || shown != (head.menu.is_some(), head.details);
        if toggle { self.terminal.command(false); }
        if let Some(url) = open { self.session_tools.open(url); }
        if reopen { self.visibility.queue(visibility::Change::from_row(row, false)); }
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
    pub(super) fn session_details(&mut self, ui: &mut Ui, chat: &mut Option<&mut dyn FnMut(&mut Ui, &Route, super::ChatPart)>) -> bool {
        let mut dirty = false;
        let node = Node::column().w_px(kit::LIST_W).h(Size::Grow).look(pxui::ui::Look::NONE.fill(kit::ink(kit::SURFACE))).flags(Flags::SCROLL.or(Flags::CLIP));
        ui.id("details", |ui| { ui.column(node, |ui| {
            ui.row(Node::row().w(Size::Grow).pad_x(S[4]).justify(pxui::ui::Justify::End), |ui| {
                if word(ui, "hide-details", "Hide details").clicked {
                    self.head.details = false;
                    dirty = true;
                }
            });
            if let Some(draw) = chat.as_mut() { draw(ui, &self.route, super::ChatPart::Changes); }
            dirty |= self.session_tools.draw_branch(ui);
        }); });
        dirty
    }
}

/// The project of a session, and its machine when that is another one.
pub(super) fn place(store: &Store, row: &SessionRow) -> String {
    let project = app_core::readers::session_actions::basename(row.worktree_of.as_deref().unwrap_or(&row.directory));
    match store.gateways.iter().find(|peer| peer.id == row.node_id).filter(|peer| store.status.as_ref().is_none_or(|status| status.node_name.as_ref() != Some(&peer.name))) {
        Some(peer) => format!("{project} · {}", peer.name),
        None => project.into(),
    }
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
