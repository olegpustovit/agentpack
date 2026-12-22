//! What the agents remember (web `ui/src/features/crew/ledger.tsx`, its System page).
use super::{ErrorKind, Fact, MemoryChange, MemoryState, PaneAction, Panes};
use crate::kit::{self, BODY, META, S, SMALL, TEXT2};
use crate::system::ledger::{wide, SUBJECT};
use crate::crew::{project_label, Agent, Thread};
use pxui::geom::Edges;
use pxui::ui::{key_of, Align, Justify, Node, Size};
use pxui::{KeyCode, Mods, Role, Ui};

/// The fact being rewritten in place, and whether its field has had the keyboard yet.
pub(super) struct Edit {
    id: Box<str>,
    text: String,
    held: bool,
}

const LONGEST: usize = 500;

impl Panes {
    pub(crate) fn draw_memory(&mut self, ui: &mut Ui) {
        let old = self.memory.as_ref().is_some_and(|rows| rows.iter().any(Fact::historical));
        self.history &= old;
        ui.row(Node::row().w(Size::Grow).justify(Justify::SpaceBetween).gap(S[3]).align(Align::Center), |ui| {
            ui.label("Memory", kit::HERO.role(Role::Heading));
            if self.history {
                if kit::word(ui, "memory-history", "Back").clicked {
                    self.history = false;
                    ui.request_frame();
                }
            } else if old && kit::quiet(ui, "memory-history", "Forgotten and replaced").clicked {
                self.history = true;
                ui.request_frame();
            }
        });
        self.draw_facts(ui, &|_| true, &[]);
    }

    /// The facts `agent` works from: a group on its page (web `<Ledger agent>`).
    pub(crate) fn draw_agent_memory(&mut self, ui: &mut Ui, agent: &Agent, threads: &[Thread]) {
        let seen = |row: &Fact| match row.scope.as_ref() {
            _ if row.state == MemoryState::Proposed => row.author == agent.id,
            "owner" => true,
            "agent" => row.scope_id == agent.id,
            "project" => agent.projects.iter().any(|project| project.project_key == row.scope_id || project_label(&project.project_key) == row.scope_id.as_ref()),
            _ => threads.iter().any(|thread| thread.id == row.scope_id && thread.members.contains(&agent.id)),
        };
        // Pinned facts past the cap stay out of a turn.
        let (mut total, mut over) = (0, Vec::new());
        for row in self.memory.iter().flatten().filter(|row| row.pinned && row.state == MemoryState::Active && seen(row)) {
            let size = row.text.encode_utf16().count().div_ceil(4);
            if total + size > 2000 { over.push(row.id.clone()); }
            total += size;
        }
        let old = self.memory.iter().flatten().any(|row| row.historical() && seen(row));
        self.history &= old;
        self.draw_facts(ui, &seen, &over);
        if !old { return; }
        ui.row(Node::row().padding(Edges::ZERO.t(S[2])), |ui| {
            if self.history {
                if kit::word(ui, "memory-history", "Back").clicked { self.history = false; }
            } else if kit::quiet(ui, "memory-history", "Forgotten and replaced").clicked {
                self.history = true;
            }
        });
    }

    /// The live fact that `id` became, `id` itself included.
    pub(crate) fn live_fact(&self, id: &str) -> Option<&Fact> {
        let rows = self.memory.as_deref()?;
        rows.iter().filter(|row| !row.historical()).find(|live| {
            // A loop in the replaced facts ends at the number of facts.
            std::iter::successors(Some(*live), |row| rows.iter().find(|older| older.id == row.supersedes)).take(rows.len()).any(|row| row.id.as_ref() == id)
        })
    }

    /// One fact a turn was given: what it says today, else what was recorded.
    pub(crate) fn draw_loaded_fact(&mut self, ui: &mut Ui, id: &str, text: &str, scope: &str, writable: bool) {
        let pending = |id: &str| self.memory_pending.as_ref().filter(|(changing, _)| changing.as_ref() == id).map(|(_, change)| change);
        if self.live_fact(id).is_some_and(|row| matches!(pending(&row.id), Some(MemoryChange::Forget | MemoryChange::Dismiss))) { return; }
        let row = self.live_fact(id).map(|row| (row.id.clone(), row.text.clone(), row.line.clone(), row.state));
        let Some((live, text, line, state)) = row else {
            loaded(ui, text, &format!("{scope} · loaded"), &mut |_| {});
            return;
        };
        ui.id(key_of(0, id), |ui| {
            let shown = match self.memory_pending.as_ref().filter(|(changing, _)| *changing == live) { Some((_, MemoryChange::Edit(text))) => text.clone(), _ => text.to_string() };
            if self.memory_edit.as_ref().is_some_and(|edit| edit.id == live) {
                self.edit_fact(ui, &live, &text);
                return;
            }
            loaded(ui, &shown, &line, &mut |ui| {
                if !writable { return; }
                if kit::quiet(ui, "edit-receipt-fact", "Edit").clicked {
                    self.memory_edit = Some(Edit { id: live.clone(), text: text.to_string(), held: false });
                    ui.request_frame();
                }
                if kit::quiet(ui, "forget-receipt-fact", "Forget").clicked {
                    self.change_fact(&live, if state == MemoryState::Proposed { MemoryChange::Dismiss } else { MemoryChange::Forget });
                }
            });
            self.draw_failure(ui, &live);
        });
    }

    // What a filter lets through; `over` are pins that a turn leaves out.
    fn draw_facts(&mut self, ui: &mut Ui, seen: &dyn Fn(&Fact) -> bool, over: &[Box<str>]) {
        let old_gateway = self.memory_read_failure.as_ref().is_some_and(|error| error.kind == ErrorKind::NeedsUpdate);
        if let Some(trace) = self.memory_read_failure.as_ref().filter(|_| !old_gateway).map(|error| error.trace.clone()) {
            if kit::banner(ui, "retry-memory-read", kit::Tone::Danger, "Couldn't load memory", "Retry") { self.action = Some(PaneAction::ReadMemory); }
            crate::shell::copy_trace(ui, trace.as_deref());
        }
        let Some(rows) = self.memory.take() else {
            if old_gateway { ui.label("Needs update", *BODY); } else if self.memory_read_failure.is_none() { kit::working_line(ui); }
            return;
        };
        if self.history {
            ui.row(Node::row().padding(Edges::ZERO.t(S[2])), |ui| { ui.label("Forgotten and replaced", BODY.weight(650).role(Role::Heading)); });
        } else if rows.iter().any(|row| row.state == MemoryState::Proposed && seen(row)) {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.b(S[3])).role(Role::List), |ui| {
                for row in rows.iter().filter(|row| row.state == MemoryState::Proposed && seen(row)) { self.draw_fact(ui, row, false); }
            });
        }
        let history = self.history;
        let list = ui.column(Node::column().w(Size::Grow).role(Role::List), |ui| {
            for row in rows.iter().filter(|row| row.state != MemoryState::Proposed && row.historical() == history && seen(row)) { self.draw_fact(ui, row, over.contains(&row.id)); }
        });
        ui.a11y_name(&list, "Memory");
        self.memory = Some(rows);
    }

    fn draw_fact(&mut self, ui: &mut Ui, row: &Fact, over: bool) {
        let pending = self.memory_pending.as_ref().filter(|(id, _)| *id == row.id).map(|(_, change)| change.clone());
        if matches!(pending, Some(MemoryChange::Forget | MemoryChange::Dismiss)) { return; }
        let pinned = match pending { Some(MemoryChange::Pin(on)) => on, _ => row.pinned };
        let proposed = row.state == MemoryState::Proposed;
        let wide = wide(ui);
        let stacked = kit::phone() && !wide;
        ui.id(key_of(0, &row.id), |ui| {
            // The bar stands in the margin; the text stays on the column.
            let edge = if proposed { S[5] } else { 0.0 };
            let node = if wide { Node::row().pad_y(S[2]) } else { if stacked { Node::column() } else { Node::row().align(Align::Center) }.pad_y(S[1]).min_h(*kit::ROW_LIST) };
            let item = ui.node("fact", node.w(Size::Grow).gap(if stacked { 0.0 } else { S[4] }).margin(Edges::ZERO.l(-edge)).role(Role::ListItem));
            ui.within(&item, &mut |ui| {
                if proposed && wide { ui.node("bar", Node::DEFAULT.w_px(edge - S[4])); }
                // Its first line stands on the baseline of the actions.
                let words = if wide { Node::column().w_px(SUBJECT).padding(Edges::ZERO.t(if proposed { 4.5 } else { 3.7 })) } else { Node::column().w(Size::Grow).padding(Edges::ZERO.l(edge)) };
                ui.column(words, |ui| {
                    if let Some(lead) = &row.lead { ui.label(lead, META.weight(600).color(kit::TEXT).line_height(20.0).grow().wrap()); }
                    if self.memory_edit.as_ref().is_some_and(|edit| edit.id == row.id) {
                        self.edit_fact(ui, &row.id, &row.text);
                    } else {
                        let text: &str = match &pending { Some(MemoryChange::Edit(text)) => text, _ => &row.text };
                        ui.label(text, BODY.line_height(20.0).color(if row.historical() { TEXT2 } else { kit::TEXT }).grow().wrap());
                    }
                    let meta = META.line_height(20.0);
                    // One text, so the thread it came from wraps with the rest.
                    let [before, after] = &row.meta;
                    let pin = match (pinned, over) { (false, _) => "", (_, true) => "pinned, over the 2,000-token cap · ", _ => "pinned · " };
                    let title = row.from.as_ref().map_or("", |(_, title)| title);
                    let line = format!("{before}{pin}{after}{title}");
                    let from = (line.len() - title.len()) as u32;
                    let mut words = |ui: &mut Ui, hovered: bool| {
                        let style = meta.grow().wrap();
                        let text = ui.label(&line, style);
                        let pin = pxui::TextSpan::new(before.len() as u32, (before.len() + pin.len()) as u32).color(kit::ink(if over { kit::TEXT } else { TEXT2 }));
                        let link = pxui::TextSpan::new(from, line.len() as u32);
                        let _ = ui.text_line_box(&text, &line, style, &[pin, if hovered { link.underline(kit::ink(TEXT2)) } else { link }]);
                    };
                    let Some((thread, title)) = &row.from else { return words(ui, false) };
                    let open = ui.pressable("source", Node::row().w(Size::Grow).role(Role::Link), &pxui::Pressable::DEFAULT, |ui, state| words(ui, state.hovered));
                    ui.a11y_name(&open.handle, title);
                    if open.clicked { self.memory_source = Some(thread.clone()); }
                });
                ui.row(kit::FIT.gap(S[4]).padding(Edges::ZERO.l(if stacked { edge } else { 0.0 })), |ui| self.draw_fact_actions(ui, row, pinned));
            });
            if proposed { kit::left_bar(ui, &item, 6.0, kit::SIGNAL, 0.0); }
            self.draw_failure(ui, &row.id);
        });
    }

    fn draw_failure(&mut self, ui: &mut Ui, fact: &str) {
        let failure = self.memory_failure.as_ref().filter(|(id, _, _)| id.as_ref() == fact).map(|(_, change, error)| (change.clone(), error.trace.clone()));
        if let Some((change, trace)) = failure {
            // A forget that may have gone through is checked, not sent again.
            let change = match change {
                MemoryChange::Forget | MemoryChange::Dismiss | MemoryChange::CheckForgotten => MemoryChange::CheckForgotten,
                other => other,
            };
            ui.row(Node::row().gap(S[4]).align(Align::Center), |ui| {
                ui.label("Couldn't update this fact", META.color(kit::DANGER));
                crate::shell::copy_trace(ui, trace.as_deref());
                if kit::word(ui, "retry-memory-write", "Retry").clicked { self.change_fact(fact, change.clone()); }
            });
        }
    }

    /// Sends a change to the fact `id`, one at a time.
    pub(crate) fn change_fact(&mut self, id: &str, change: MemoryChange) {
        if self.memory_pending.is_none() { self.action = Some(PaneAction::Memory(id.into(), change)); }
    }

    fn draw_fact_actions(&mut self, ui: &mut Ui, row: &Fact, pinned: bool) {
        match row.state {
            MemoryState::Proposed => {
                if kit::word(ui, "approve", "Approve").clicked { self.change_fact(&row.id, MemoryChange::Approve); }
                if kit::quiet(ui, "dismiss", "Dismiss").clicked { self.change_fact(&row.id, MemoryChange::Dismiss); }
            }
            MemoryState::Active => {
                if kit::quiet(ui, "edit", "Edit").clicked {
                    self.memory_edit = Some(Edit { id: row.id.clone(), text: row.text.to_string(), held: false });
                    ui.request_frame();
                }
                if kit::quiet(ui, "pin", if pinned { "Unpin" } else { "Pin" }).clicked { self.change_fact(&row.id, MemoryChange::Pin(!pinned)); }
                if kit::quiet(ui, "forget", "Forget").clicked { self.change_fact(&row.id, MemoryChange::Forget); }
            }
            MemoryState::Forgotten | MemoryState::Replaced => {
                if kit::word(ui, "restore", "Restore").clicked { self.change_fact(&row.id, MemoryChange::Restore); }
            }
        }
    }

    // Enter saves; Escape, or leaving the field, keeps the old words.
    fn edit_fact(&mut self, ui: &mut Ui, id: &str, before: &str) {
        let Some(edit) = &mut self.memory_edit else { return };
        let grab = !edit.held;
        let mut focused = false;
        let h = if kit::phone() { 28.0 } else { 22.0 };
        ui.stack(Node::stack().w(Size::Grow).h_px(h).look(pxui::theme::Look::NONE.fill(kit::ink(kit::SURFACE))), |ui| {
            let field = kit::field(ui, "edit-memory", &edit.text, &kit::Field { name: "Memory", underlined: true, grab, h: Some(h), ..Default::default() });
            if let Some(text) = field.changed { edit.text = text.chars().take(LONGEST).collect(); }
            focused = field.focused;
        });
        let left = edit.held && !focused;
        edit.held |= focused;
        if grab && !edit.held { ui.request_frame(); }
        let save = focused && ui.key_pressed(KeyCode::Enter, Mods::NONE);
        if save {
            let text = edit.text.trim().to_owned();
            if !text.is_empty() && text != before { self.change_fact(id, MemoryChange::Edit(text)); }
        }
        if save || left || ui.key_pressed(KeyCode::Escape, Mods::NONE) {
            self.memory_edit = None;
            ui.request_frame();
        }
    }
}

/// A fact in 13/20 with its line and what can be done to it.
fn loaded(ui: &mut Ui, text: &str, line: &str, actions: &mut dyn FnMut(&mut Ui)) {
    ui.column(Node::column().w(Size::Grow).pad_y(S[1]).role(Role::ListItem), |ui| {
        ui.label(text, SMALL.line_height(20.0).grow().wrap());
        ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Center), |ui| {
            ui.label(line, META.grow().wrap());
            actions(ui);
        });
    });
}
