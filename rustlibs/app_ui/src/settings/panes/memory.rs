//! What the agents remember (web `ui/src/features/crew/ledger.tsx`, its System page).
use super::{ErrorKind, Fact, MemoryChange, MemoryState, PaneAction, Panes};
use crate::kit::{self, BODY, META, S, TEXT2};
use crate::system::ledger::{wide, SUBJECT};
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
        } else if rows.iter().any(|row| row.state == MemoryState::Proposed) {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.b(S[3])).role(Role::List), |ui| {
                for row in rows.iter().filter(|row| row.state == MemoryState::Proposed) { self.draw_fact(ui, row); }
            });
        }
        let history = self.history;
        let list = ui.column(Node::column().w(Size::Grow).role(Role::List), |ui| {
            for row in rows.iter().filter(|row| row.state != MemoryState::Proposed && row.historical() == history) { self.draw_fact(ui, row); }
        });
        ui.a11y_name(&list, "Memory");
        self.memory = Some(rows);
    }

    fn draw_fact(&mut self, ui: &mut Ui, row: &Fact) {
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
                        self.edit_fact(ui, row);
                    } else {
                        let text: &str = match &pending { Some(MemoryChange::Edit(text)) => text, _ => &row.text };
                        ui.label(text, BODY.line_height(20.0).color(if row.historical() { TEXT2 } else { kit::TEXT }).grow().wrap());
                    }
                    let meta = META.line_height(20.0);
                    ui.row(Node::row().w(Size::Grow).wrap(), |ui| {
                        ui.label(&row.meta[usize::from(pinned)], meta.wrap());
                        if let Some((thread, title)) = &row.from {
                            let open = ui.pressable("source", kit::FIT.role(Role::Link), &pxui::Pressable::DEFAULT, |ui, state| {
                                let text = ui.label(title, meta.wrap());
                                if state.hovered {
                                    ui.canvas_over(&text, |paint, rect| paint.fill(pxui::geom::Rect::new(rect.x, rect.y + 15.0, rect.w, 1.0), pxui::Fill::new(kit::ink(TEXT2))));
                                }
                            });
                            ui.a11y_name(&open.handle, title);
                            if open.clicked { self.memory_source = Some(thread.clone()); }
                        }
                    });
                });
                ui.row(kit::FIT.gap(S[4]).padding(Edges::ZERO.l(if stacked { edge } else { 0.0 })), |ui| self.draw_fact_actions(ui, row, pinned));
            });
            if proposed { kit::left_bar(ui, &item, 6.0, kit::SIGNAL, 0.0); }
            let failure = self.memory_failure.as_ref().filter(|(id, _, _)| *id == row.id).map(|(_, change, error)| (change.clone(), error.trace.clone()));
            if let Some((change, trace)) = failure {
                // A forget that may have gone through is checked, not sent again.
                let change = match change {
                    MemoryChange::Forget | MemoryChange::Dismiss | MemoryChange::CheckForgotten => MemoryChange::CheckForgotten,
                    other => other,
                };
                ui.row(Node::row().gap(S[4]).align(Align::Center), |ui| {
                    ui.label("Couldn't update this fact", META.color(kit::DANGER));
                    crate::shell::copy_trace(ui, trace.as_deref());
                    if kit::word(ui, "retry-memory-write", "Retry").clicked { self.change_fact(row, change.clone()); }
                });
            }
        });
    }

    fn change_fact(&mut self, row: &Fact, change: MemoryChange) {
        if self.memory_pending.is_none() { self.action = Some(PaneAction::Memory(row.id.clone(), change)); }
    }

    fn draw_fact_actions(&mut self, ui: &mut Ui, row: &Fact, pinned: bool) {
        match row.state {
            MemoryState::Proposed => {
                if kit::word(ui, "approve", "Approve").clicked { self.change_fact(row, MemoryChange::Approve); }
                if kit::quiet(ui, "dismiss", "Dismiss").clicked { self.change_fact(row, MemoryChange::Dismiss); }
            }
            MemoryState::Active => {
                if kit::quiet(ui, "edit", "Edit").clicked {
                    self.memory_edit = Some(Edit { id: row.id.clone(), text: row.text.to_string(), held: false });
                    ui.request_frame();
                }
                if kit::quiet(ui, "pin", if pinned { "Unpin" } else { "Pin" }).clicked { self.change_fact(row, MemoryChange::Pin(!pinned)); }
                if kit::quiet(ui, "forget", "Forget").clicked { self.change_fact(row, MemoryChange::Forget); }
            }
            MemoryState::Forgotten | MemoryState::Replaced => {
                if kit::word(ui, "restore", "Restore").clicked { self.change_fact(row, MemoryChange::Restore); }
            }
        }
    }

    // Enter saves; Escape, or leaving the field, keeps the old words.
    fn edit_fact(&mut self, ui: &mut Ui, row: &Fact) {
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
            if !text.is_empty() && *text != *row.text { self.change_fact(row, MemoryChange::Edit(text)); }
        }
        if save || left || ui.key_pressed(KeyCode::Escape, Mods::NONE) {
            self.memory_edit = None;
            ui.request_frame();
        }
    }
}
