//! What one turn was given (web threads/inspector.tsx): a 320 px column beside the thread, or over it in a narrow window.
use app_core::text::Text;
use super::{harness_name, Action, Context, Crew};
use crate::kit::{self, BODY, CTL, GROUP, MARGIN, META, S, SMALL, TEXT2};
use crate::settings::Panes;
use crate::Route;
use app_core::readers::system_panes::ReceiptMemory;
use app_core::store::Store;
use pxui::ui::{key_of, Align, Edges, Justify, Node, Size};
use pxui::{Fill, Pressable, Rect, Role, Ui};

fn estimate(text: &str) -> u64 { text.encode_utf16().count().div_ceil(4) as u64 }

/// "800", "8k", "1.2k".
pub(super) fn tokens(count: u64) -> Text {
    if count < 1000 { return text!("{count}"); }
    let short = text!("{:.1}", count as f64 / 1000.0);
    text!("{}k", short.strip_suffix(".0").unwrap_or(&short))
}

fn plural(count: usize, one: &str, many: &str) -> Text { text!("{count} {}", if count == 1 { one } else { many }) }

fn section(ui: &mut Ui, title: &str, size: Option<u64>, mut f: impl FnMut(&mut Ui)) {
    ui.id(key_of(0, title), |ui| {
        let section = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[5])).role(Role::Group), |ui| {
            let head = ui.row(Node::row().w(Size::Grow).justify(Justify::SpaceBetween).gap(S[3]).padding(Edges::ZERO.b(1.0)), |ui| {
                ui.label(title, GROUP.role(Role::Heading));
                if let Some(size) = size { ui.label_fmt(format_args!("≈{}", tokens(size)), GROUP.weight(400)); }
            });
            kit::rule(ui, &head, false);
            f(ui);
        });
        ui.a11y_name(&section, title);
    });
}

/// A name and its number at the end of the line.
fn line(ui: &mut Ui, name: &str, value: &str) {
    ui.row(Node::row().w(Size::Grow).min_h(24.0).justify(Justify::SpaceBetween).align(Align::Baseline).gap(S[3]), |ui| {
        ui.label(name, SMALL.grow().ellipsis());
        ui.label(value, META.tabular());
    });
}

fn words(ui: &mut Ui, text: &str) { ui.label(text, SMALL.line_height(20.0).grow().wrap()); }

impl Crew {
    /// The open receipt of thread `index`, drawn over the thread when the window is narrow.
    pub(super) fn draw_inspector(&mut self, ui: &mut Ui, store: &Store, index: usize, memory: &mut Panes, writable: bool) -> Option<Route> {
        let thread = &self.threads[index];
        let context = thread.context.as_ref()?;
        let shown = context.key.split('@').next().unwrap_or_default();
        let agent = self.agent(shown)?;
        let to = |key: Option<&str>| Some(Route::Thread { id: thread.id.clone(), context: key.map(Box::from) });
        let over = ui.content_rect().w <= 1100.0;
        let phone = kit::phone();
        let (mut next, mut read) = (None, false);
        let node = if over { Node::column().w(Size::Grow) } else { Node::column().w_px(320.0) };
        let pad = if phone { *MARGIN } else { S[5] };
        let aside = ui.node("context", node.h(Size::Grow).look(pxui::theme::Look::NONE.fill(kit::ink(kit::BG))).role(Role::Group));
        ui.a11y_name(&aside, &text!("{}'s context", agent.name));
        ui.within(&aside, &mut |ui| {
            kit::scroll(ui, "context-details", Node::column().w(Size::Grow).h(Size::Grow).padding(Edges::new(if over { pad } else { pad + 1.0 }, 0.0, pad, S[5])), |ui| {
                ui.row(Node::row().w(Size::Grow).h_px(if phone { 44.0 } else { 40.0 }).justify(Justify::SpaceBetween).align(Align::Center), |ui| {
                    ui.label("Context", kit::HEAD.role(Role::Heading));
                    if kit::quiet(ui, "close-context", "Close").clicked { next = to(None); }
                });
                if thread.replied.len() > 1 {
                    ui.row(kit::FIT.gap(S[4]), |ui| for id in &thread.replied {
                        let on = id.as_ref() == shown;
                        let pick = ui.pressable(key_of(0, id), kit::FIT.role(Role::Button).h_px(*CTL).align(Align::Center), &Pressable::DEFAULT.selected(on), |ui, _| {
                            let style = SMALL.weight(700).color(if on { kit::TEXT } else { TEXT2 });
                            let text = ui.label(self.name(id), style);
                            if on { kit::underline(ui, &text, style); }
                        });
                        ui.a11y_name(&pick.handle, self.name(id));
                        if pick.clicked { next = to(Some(id)); }
                    });
                }
                if let Some(sent) = &context.sent { ui.label_fmt(format_args!("Sent for “{sent}”"), META.grow().ellipsis()); }
                if let Some(error) = &context.receipt_error {
                    ui.row(Node::row().w(Size::Grow).gap(S[2]).align(Align::Center).padding(Edges::ZERO.t(S[3])), |ui| {
                        ui.label("Couldn't load receipt", *META);
                        crate::shell::copy_trace(ui, error.trace.as_deref());
                        read |= writable && kit::quiet(ui, "retry-receipt", "Retry").clicked;
                    });
                    return;
                }
                self.draw_receipt(ui, context, agent, memory, writable);
                let source = context.turn_session.as_ref().and_then(|id| {
                    let node = store.sessions.iter().chain(&store.history).find(|row| row.id == *id).map(|row| &row.node_id).or(context.source_node.as_ref())?;
                    Some((node, id))
                });
                if let Some((node, id)) = source {
                    ui.node("gap", Node::DEFAULT.h_px(S[5]));
                    if kit::quiet(ui, "turn-source", "Open source chat").clicked {
                        next = Some(Route::Session { machine: node.clone(), id: id.clone(), filters: Default::default() });
                    }
                }
            });
        });
        if !over { ui.canvas_over(&aside, |paint, rect| paint.fill(Rect::new(rect.x, rect.y, 1.0, rect.h), Fill::new(kit::ink(kit::TEXT)))); }
        if read { self.action = Some(Action::ReadThread); }
        next
    }

    fn draw_receipt(&self, ui: &mut Ui, context: &Context, agent: &super::Agent, memory: &mut Panes, writable: bool) {
        let harness = context.harness.as_deref().filter(|name| !name.is_empty()).unwrap_or(if agent.harness.is_empty() { "claude" } else { &agent.harness });
        let detail = &context.detail;
        ui.row(Node::row().w(Size::Grow).align(Align::Baseline), |ui| match context.usage.filter(|(_, size)| *size > 0) {
            Some((used, size)) => {
                ui.label_fmt(format_args!("{}% of {}", (used as f64 / size as f64 * 100.0).round(), tokens(size)), BODY.tabular());
                ui.label(" · measured", *META);
            }
            None => { ui.label_fmt(format_args!("{} doesn't report context size", harness_name(harness)), BODY.grow().wrap()); }
        });
        if let Some(reason) = &context.harness_reason { ui.label_fmt(format_args!("{} · {reason}", harness_name(harness)), META.grow().wrap()); }
        let instructions = context.instructions.as_deref().unwrap_or(&agent.instructions);
        if !instructions.is_empty() {
            section(ui, "Instructions", detail.instructions_tokens.or_else(|| Some(estimate(instructions))), |ui| {
                ui.node("gap", Node::DEFAULT.h_px(S[1]));
                words(ui, instructions);
            });
        }
        let (loaded, omitted) = (detail.memories.as_deref().unwrap_or_default(), detail.not_loaded.as_ref().map_or(0, Vec::len));
        if !loaded.is_empty() || omitted > 0 {
            let sum = loaded.iter().map(|row| match row { ReceiptMemory::Legacy(id) => estimate(id), ReceiptMemory::Fact { id, text, .. } => estimate(text.as_deref().unwrap_or(id)) }).sum();
            section(ui, "Memory", detail.memories_tokens.or(Some(sum)), |ui| {
                for row in loaded {
                    let (id, text, scope) = match row {
                        ReceiptMemory::Legacy(id) => (id, id.as_ref(), "memory"),
                        ReceiptMemory::Fact { id, scope, text } => (id, text.as_deref().unwrap_or(id), scope.as_deref().unwrap_or("memory")),
                    };
                    memory.draw_loaded_fact(ui, id, text, scope, writable);
                }
                if omitted > 0 {
                    ui.node("gap", Node::DEFAULT.h_px(S[1]));
                    ui.label_fmt(format_args!("{} not loaded (2,000-token cap)", plural(omitted, "memory", "memories")), META.grow().wrap());
                }
            });
        }
        if let Some(summary) = &context.summary {
            section(ui, "Summary", detail.summary_tokens.or_else(|| Some(estimate(summary))), |ui| {
                ui.node("gap", Node::DEFAULT.h_px(S[1]));
                words(ui, summary);
                if let Some(count) = detail.covered_posts { ui.label_fmt(format_args!("Covers {}", plural(count as usize, "earlier post", "earlier posts")), *META); }
            });
        }
        if let Some(count) = detail.posts_count {
            section(ui, "Posts", detail.posts_tokens, |ui| line(ui, &text!("From “{}'s context starts here”", agent.name), &text!("{count}")));
        }
        if let Some(results) = detail.results.as_ref().filter(|rows| !rows.is_empty()) {
            let size = |tokens: Option<u64>, bytes: Option<u64>| tokens.unwrap_or_else(|| bytes.unwrap_or(0).div_ceil(4));
            section(ui, "Build results", detail.results_tokens.or_else(|| Some(results.iter().map(|row| size(row.tokens, row.bytes)).sum())), |ui| {
                for row in results { line(ui, row.name.as_deref().unwrap_or("Build result"), &text!("≈{}", tokens(size(row.tokens, row.bytes)))); }
            });
        }
    }
}

#[cfg(test)]
#[test]
fn crew_context_sizes_are_short() {
    assert_eq!([tokens(999), tokens(8000), tokens(1240), tokens(200_000)], ["999", "8k", "1.2k", "200k"]);
    assert_eq!(estimate("12345"), 2);
}
