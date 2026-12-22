use super::{Action, Context, Crew, ReceiptFact};
use crate::Route;
use crate::settings::MemoryChange;
use app_core::client::Error;
use app_core::readers::system_panes::ReceiptMemory;
use pxui::ui::{Menu, MenuContext, MenuItem, Node, Size};
use pxui::{Button, Label, TextField, Ui};

#[derive(Default)]
pub(super) struct FactEditor {
    draft: Option<(Box<str>, String)>,
    pending: Option<(Box<str>, MemoryChange)>,
    failure: Option<Error>,
}

impl FactEditor {
    pub(super) fn draw_receipt(
        &mut self,
        ui: &mut Ui,
        receipt: &Context,
        writable: bool,
    ) -> Option<Action> {
        if let Some(error) = &receipt.receipt_error {
            ui.label("Couldn't load receipt", Label::CAPTION);
            crate::shell::copy_trace(ui, error.trace.as_deref());
            if writable
                && ui
                    .button("retry-receipt", "Retry", &Button::DEFAULT)
                    .clicked
            {
                return Some(Action::ReadThread);
            }
        }
        let mut action = None;
        let body = Label::BODY.wrap().grow();
        let detail = &receipt.detail;
        for value in [
            &receipt.context_size,
            &receipt.harness,
            &receipt.model,
            &receipt.harness_reason,
        ]
        .into_iter()
        .flatten()
        {
            ui.label(value, body);
        }
        ui.scroll_view(
            "context-details",
            Node::column().w(Size::Grow).h_px(144.0).gap(4.0),
            |ui| {
                if let Some(instructions) = &receipt.instructions {
                    heading(ui, "Instructions", detail.instructions_tokens);
                    ui.label(instructions, body);
                }
                let has_memories = detail
                    .memories
                    .as_ref()
                    .is_some_and(|rows| !rows.is_empty());
                let omitted = detail.not_loaded.as_ref().map_or(0, Vec::len);
                if has_memories || omitted > 0 {
                    heading(ui, "Memory", detail.memories_tokens);
                    for memory in detail.memories.iter().flatten() {
                        let recorded = match memory {
                            ReceiptMemory::Legacy(id) | ReceiptMemory::Fact { id, .. } => id,
                        };
                        if let Some(fact) = receipt
                            .facts
                            .iter()
                            .find(|row| &row.recorded_id == recorded)
                        {
                            ui.id(pxui::ui::key_of(0, recorded), |ui| {
                                action = self.draw_fact(ui, fact, writable).or(action.take());
                            });
                            continue;
                        }
                        match memory {
                            ReceiptMemory::Legacy(id) => {
                                ui.label(id, body);
                            }
                            ReceiptMemory::Fact { id, scope, text } => {
                                ui.label(text.as_deref().unwrap_or(id), body);
                                if let Some(scope) = scope {
                                    ui.label(scope, Label::CAPTION);
                                }
                            }
                        }
                    }
                    if omitted > 0 {
                        ui.label_fmt(
                            format_args!("{omitted} memories not loaded"),
                            Label::CAPTION,
                        );
                    }
                }
                if let Some(summary) = &receipt.summary {
                    heading(ui, "Summary", detail.summary_tokens);
                    ui.label(summary, body);
                    if let Some(count) = detail.covered_posts {
                        ui.label_fmt(format_args!("Covers {count} earlier posts"), Label::CAPTION);
                    }
                }
                if let Some(count) = detail.posts_count {
                    heading(ui, "Posts", detail.posts_tokens);
                    ui.label_fmt(format_args!("{count} posts"), body);
                    if let Some(seq) = detail.context_start_seq {
                        ui.label_fmt(
                            format_args!("Context starts at message {seq}"),
                            Label::CAPTION,
                        );
                    }
                }
                if let Some(results) = detail.results.as_ref().filter(|rows| !rows.is_empty()) {
                    heading(ui, "Build results", detail.results_tokens);
                    for result in results {
                        ui.row(Node::row().gap(8.0), |ui| {
                            ui.label(result.name.as_deref().unwrap_or("Build result"), body);
                            if let Some(tokens) = result
                                .tokens
                                .or_else(|| result.bytes.map(|bytes| bytes.div_ceil(4)))
                            {
                                ui.label_fmt(format_args!("≈{tokens} tokens"), Label::CAPTION);
                            }
                        });
                    }
                }
            },
        );
        action
    }

    fn draw_fact(&mut self, ui: &mut Ui, fact: &ReceiptFact, writable: bool) -> Option<Action> {
        let mut change = None;
        let pending = self.pending.as_ref().filter(|(id, _)| id == &fact.live_id);
        let ready = writable && (self.pending.is_none() || self.failure.is_some());
        if let Some((_, draft)) = self.draft.as_mut().filter(|(id, _)| id == &fact.live_id) {
            if let Some(text) = ui
                .text_field("edit-fact", draft, &TextField::DEFAULT.name("Memory"))
                .changed
            {
                draft.clear();
                draft.push_str(text);
            }
            let text = draft.trim();
            if ui
                .button(
                    "save-fact",
                    "Save",
                    &Button::DEFAULT
                        .disabled(!ready || text.is_empty() || text.chars().count() > 500),
                )
                .clicked
            {
                change = Some(MemoryChange::Edit(text.to_owned()));
                self.draft = None;
            } else if ui.button("cancel-fact", "Cancel", &Button::DEFAULT).clicked {
                self.draft = None;
            }
        } else {
            let text = match pending {
                Some((_, MemoryChange::Edit(text))) if self.failure.is_none() => text.as_str(),
                _ => &fact.text,
            };
            ui.label(text, Label::BODY.wrap().grow());
            ui.label(&fact.scope, Label::CAPTION);
            if writable
                && ui
                    .button(
                        "edit-receipt-fact",
                        "Edit",
                        &Button::DEFAULT.disabled(!ready),
                    )
                    .clicked
            {
                self.draft = Some((fact.live_id.clone(), fact.text.to_string()));
            }
            if writable
                && ui
                    .button(
                        "forget-receipt-fact",
                        "Forget",
                        &Button::DEFAULT.disabled(!ready),
                    )
                    .clicked
            {
                change = Some(MemoryChange::Forget);
            }
        }
        if let Some(((_, failed), error)) = pending.zip(self.failure.as_ref()) {
            ui.label("Couldn't update this fact", Label::CAPTION);
            crate::shell::copy_trace(ui, error.trace.as_deref());
            if writable
                && ui
                    .button("retry-receipt-fact", "Retry", &Button::DEFAULT)
                    .clicked
            {
                change = Some(match failed {
                    MemoryChange::Forget | MemoryChange::CheckForgotten => MemoryChange::CheckForgotten,
                    other => other.clone(),
                });
            }
        }
        change.map(|change| {
            self.failure = None;
            self.pending = Some((fact.live_id.clone(), change.clone()));
            Action::ChangeReceiptFact(fact.live_id.clone(), change)
        })
    }
}

impl Crew {
    pub fn finish_receipt_fact(&mut self, id: &str, result: Result<(), Error>) {
        if self
            .receipt_editor
            .pending
            .as_ref()
            .is_some_and(|(active, _)| active.as_ref() == id)
        {
            self.receipt_editor.failure = result.err().filter(|error| error.kind != app_core::client::ErrorKind::ReviewRequired);
            if self.receipt_editor.failure.is_none() {
                self.receipt_editor.pending = None;
            }
        }
    }
}

fn heading(ui: &mut Ui, heading: &'static str, tokens: Option<u64>) {
    ui.row(Node::row().gap(8.0), |ui| {
        ui.label(heading, Label::BODY.bold());
        if let Some(tokens) = tokens {
            ui.label_fmt(format_args!("{tokens} tokens"), Label::CAPTION);
        }
    });
}

impl Crew {
    pub(super) fn draw_thread_menu(&mut self, ui: &mut Ui) -> Option<Route> {
        let (id, point) = self.thread_menu.as_ref()?;
        let Some(thread) = self.threads.iter().find(|row| row.id == *id) else {
            self.thread_menu = None;
            return None;
        };
        // The gateway accepts at most 64 members per thread.
        let mut items = [MenuItem::new(""); 67];
        items[0] = MenuItem::new("Open thread").id(-2);
        items[1] = MenuItem::new("Copy link").id(-3);
        let mut count = 2;
        for (index, member) in thread.members.iter().take(64).enumerate() {
            if let Some(agent) = self.agents.iter().find(|row| row.id == *member) {
                items[count] = MenuItem::new(if thread.members.len() == 1 {
                    "Agent settings…"
                } else {
                    &agent.name
                })
                .id(index as i64);
                count += 1;
            }
        }
        items[count] = MenuItem::new("Delete thread…")
            .id(-1)
            .danger()
            .disabled(self.deleting.is_some() || self.thread_unavailable(id).is_some());
        let menu = ui.menu(
            "crew-thread-menu",
            *point,
            &items[..=count],
            &Menu::DEFAULT
                .name("Thread actions and agent settings")
                .context(MenuContext::DEFAULT),
        );
        if menu.dismissed || menu.chosen.is_some() {
            self.thread_menu = None;
        }
        match menu.chosen_id {
            Some(-3) => {
                let _ = ui.request_clipboard_write(&format!("agentpack://agents/t/{}", thread.id));
                None
            }
            Some(-2) => Some(Route::Thread {
                id: thread.id.clone(),
                context: None,
            }),
            Some(-1) => {
                self.delete_thread = Some(thread.id.clone());
                None
            }
            Some(index) => thread
                .members
                .get(index as usize)
                .map(|id| Route::CrewEdit { id: id.clone() }),
            _ => None,
        }
    }
}
