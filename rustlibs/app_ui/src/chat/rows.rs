use super::Action;
use app_core::store::ChatItem;
use pxui::{ui::Node, Button, Label, Ui};

const BODY: Label = super::REPLY_TEXT;
const HEADER: Label = Label::CAPTION.bold();
const TOOL: Button = Button::DEFAULT;
const OUTPUT: Label = Label::MONO.wrap().grow();

pub(super) fn visible(kind: &str) -> bool {
    matches!(
        kind,
        "prompt"
            | "user_message_chunk"
            | "agent_message_chunk"
            | "tool_call"
            | "diff"
            | "plan"
            | "plan_update"
            | "subagent_update"
            | "mcp"
            | "script"
            | "session_card"
            | "goal_update"
            | "notice"
            | "session_message"
    )
}

pub(super) fn draw(ui: &mut Ui, item: &ChatItem, expanded: bool) -> Option<Action> {
    let mut action = None;
    ui.column(
        Node::column()
            .pad_x(16.0)
            .pad_y(super::ROW_PADDING_Y)
            .gap(3.0),
        |ui| {
            let text = item.text.as_deref().unwrap_or_default();
            match item.kind.as_ref() {
                "prompt" | "user_message_chunk" => { user(ui, text); }
                "agent_message_chunk" | "session_message" => action = agent(ui, text),
                "tool_call" => action = tool(ui, "Tool", item, expanded),
                "diff" => action = diff(ui, item, expanded),
                "plan" | "plan_update" => plan(ui, text),
                "subagent_update" => action = subagent(ui, item),
                "mcp" => action = mcp(ui, item, expanded),
                "script" => action = script(ui, item, expanded),
                "session_card" => action = session(ui, item),
                "goal_update" => goal(ui, item),
                "notice" => notice(ui, item),
                _ => {}
            }
        },
    );
    action
}

fn user(ui: &mut Ui, text: &str) -> pxui::Handle {
    ui.label("You", HEADER);
    ui.label(text, BODY.bold())
}

pub(super) fn sent(ui: &mut Ui, text: &str, files: &[app_core::images::Attachment]) {
    ui.column(
        Node::column()
            .pad_x(16.0)
            .pad_y(super::ROW_PADDING_Y)
            .gap(3.0),
        |ui| {
            let body = user(ui, text);
            ui.selectable_text(&body);
            for file in files {
                ui.label(file.name(), Label::CAPTION);
            }
        },
    );
}

fn agent(ui: &mut Ui, text: &str) -> Option<Action> {
    if !text.is_empty() {
        ui.label(text, BODY);
        None
    } else {
        ui.label("Attachment", HEADER);
        ui.button("preview", "Preview attached image", &TOOL)
            .clicked
            .then_some(Action::OpenPanel(super::Panel::QuickLook))
    }
}

fn tool_status(status: &str) -> &'static str {
    match status {
        "completed" => "✓",
        "failed" => "×",
        "in_progress" => "…",
        _ => "○",
    }
}

fn tool(ui: &mut Ui, heading: &str, item: &ChatItem, expanded: bool) -> Option<Action> {
    let glyph = tool_status(item.status.as_deref().unwrap_or_default());
    let mut action = None;
    ui.row(Node::row().gap(8.0), |ui| {
        ui.label(glyph, HEADER);
        if ui
            .button("output", item.text.as_deref().unwrap_or(heading), &TOOL)
            .clicked
        {
            action = Some(Action::Expand(item.seq));
        }
    });
    if expanded {
        ui.label(item.detail.as_deref().unwrap_or("No output yet"), OUTPUT);
    }
    action
}

fn diff(ui: &mut Ui, item: &ChatItem, expanded: bool) -> Option<Action> {
    ui.label("Changes", HEADER);
    tool(ui, "Diff", item, expanded)
}

fn plan(ui: &mut Ui, text: &str) {
    ui.label("Plan", HEADER);
    ui.label(text, BODY);
}

fn subagent(ui: &mut Ui, item: &ChatItem) -> Option<Action> {
    ui.label(item.text.as_deref().unwrap_or("Subagent"), HEADER);
    ui.label(item.status.as_deref().unwrap_or("working"), Label::CAPTION);
    (item.target.is_some() && ui.button("open", "Open", &TOOL).clicked)
        .then_some(Action::OpenSubagent(item.seq))
}

fn mcp(ui: &mut Ui, item: &ChatItem, expanded: bool) -> Option<Action> {
    ui.label("MCP", HEADER);
    tool(ui, "MCP call", item, expanded)
}

fn script(ui: &mut Ui, item: &ChatItem, expanded: bool) -> Option<Action> {
    ui.label("Script", HEADER);
    tool(ui, "Ran script", item, expanded)
}

fn session(ui: &mut Ui, item: &ChatItem) -> Option<Action> {
    ui.label("Session", HEADER);
    (item.target.is_some()
        && ui
            .button(
                "session",
                item.text.as_deref().unwrap_or("Open chat"),
                &TOOL,
            )
            .clicked)
        .then_some(Action::OpenSession(item.seq))
}

fn notice(ui: &mut Ui, item: &ChatItem) {
    ui.label(item.text.as_deref().unwrap_or("Notice"), HEADER);
    if let Some(detail) = &item.detail {
        ui.label(detail, BODY);
    }
}

fn goal(ui: &mut Ui, item: &ChatItem) {
    ui.row(Node::row().gap(8.0), |ui| {
        ui.label("Goal", HEADER);
        ui.label(item.text.as_deref().unwrap_or_default(), BODY);
        let state = match item.status.as_deref() {
            Some("active") => "Active",
            Some("paused") => "Paused",
            Some("met") => "Met",
            Some("cleared") => "Cleared",
            _ => return,
        };
        ui.label(state, Label::CAPTION);
    });
}
