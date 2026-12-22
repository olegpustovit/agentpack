use super::{Context, Crew};
use crate::Route;
use app_core::readers::system_panes::ReceiptMemory;
use pxui::ui::{Menu, MenuContext, MenuItem, Node, Size};
use pxui::{Label, Ui};

pub(super) fn draw_receipt(ui: &mut Ui, receipt: &Context) {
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
