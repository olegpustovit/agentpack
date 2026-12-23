use super::*;
use crate::chat::{requests::Asker, Answer};
use app_core::store::ChatItem;
use pxui::{testing, FrameIn, Role};

fn item(seq: u64, kind: &str, text: &str) -> ChatItem {
    ChatItem {
        seq,
        ts: 0,
        kind: kind.into(),
        text: Some(text.into()),
        subagent: None,
        status: None,
        detail: None,
        target: None,
    }
}

#[test]
fn rich_chat_draws_every_row_kind() {
    let store = app_core::fixtures::store();
    let mut view = ChatView::new(&store).unwrap();
    view.apply(Action::Select(1), &store);
    let mut draw = |ui: &mut Ui| {
        view.frame(ui, &store);
    };
    let mut ui = crate::doc::frames(1, &mut draw);
    ui.frame(&FrameIn::new(1200.0, 900.0), &mut draw).unwrap();
    for (role, label) in [
        (Role::Label, "You"),
        (Role::Label, "Attachment"),
        (Role::Label, "Changes"),
        (Role::Label, "Plan"),
        (Role::Label, "Fixture helper"),
        (Role::Label, "MCP"),
        (Role::Label, "Script"),
        (Role::Button, "Related chat"),
        (Role::Label, "Fixture notice"),
    ] {
        assert!(testing::find(&ui, role, label).is_some(), "missing {label}");
    }
    let reply = store.chats[1]
        .items
        .iter()
        .find(|row| row.kind.as_ref() == "agent_message_chunk" && row.text.is_some())
        .unwrap();
    assert!(testing::find(&ui, Role::Label, reply.text.as_deref().unwrap()).is_some());
    let tool = store.chats[1]
        .items
        .iter()
        .find(|row| row.kind.as_ref() == "tool_call")
        .unwrap();
    assert!(testing::find(&ui, Role::Button, tool.text.as_deref().unwrap()).is_some());
}

#[test]
fn growing_chat_follows_until_reader_leaves_and_jumps_back() {
    let mut store = app_core::fixtures::store();
    store.chats[0].items = (1..=50)
        .map(|id| item(id, "agent_message_chunk", "Fixture reply"))
        .collect();
    let mut view = ChatView::new(&store).unwrap();
    let mut ui = crate::doc::frames(1, &mut |ui| {
        view.frame(ui, &store);
    });
    let draw = |ui: &mut Ui, view: &mut ChatView, store: &Store| {
        ui.frame(&FrameIn::new(700.0, 360.0), &mut |ui| {
            view.frame(ui, store);
        })
        .unwrap();
        view.finish_frame(ui, store);
    };
    for _ in 0..3 {
        draw(&mut ui, &mut view, &store);
    }
    let list = view.scroll_handle().unwrap();
    assert!(
        ui.scroll(&list).settled > 500.0,
        "viewport={:?} offset={:?} visible={:?}",
        ui.rect(&list),
        ui.scroll(&list),
        view.visible
    );
    ui.set_scroll_offset(&list, 100.0);
    draw(&mut ui, &mut view, &store);
    assert!(!view.follow);
    store.chats[0]
        .items
        .push(item(51, "agent_message_chunk", "New reply"));
    view.refresh(&store.chats[0]);
    draw(&mut ui, &mut view, &store);
    assert!((ui.scroll(&list).settled - 100.0).abs() < 1.0);
    view.apply(Action::Latest, &store);
    for _ in 0..3 {
        draw(&mut ui, &mut view, &store);
    }
    assert!(view.follow);
    assert!(testing::find(&ui, Role::Label, "New reply").is_some());
}

#[test]
fn every_supported_row_kind_uses_its_recorded_id() {
    let rows = [
        ("user_message_chunk", "You", Role::Label, "Fixture prompt"),
        (
            "agent_message_chunk",
            "Fixture reply",
            Role::Label,
            "Fixture reply",
        ),
        ("tool_call", "Read", Role::Button, "Read"),
        ("diff", "Changes", Role::Label, "Edit"),
        ("plan", "Plan", Role::Label, "Fixture step"),
        ("subagent_update", "Helper", Role::Label, "Helper"),
        ("mcp", "MCP", Role::Label, "List"),
        ("script", "Script", Role::Label, "Run"),
        ("session_card", "Session", Role::Label, "Fixture chat"),
        ("notice", "Fixture notice", Role::Label, "Fixture notice"),
    ];
    for (i, (kind, label, role, text)) in rows.into_iter().enumerate() {
        let row = item(i as u64 + 500, kind, text);
        let ui = crate::doc::frames(2, &mut |ui| {
            ui.list("rows", 1, 80.0, &|_| row.seq as i64, |ui, _| {
                super::rows::draw(ui, &row, false);
            });
        });
        assert!(
            testing::find(&ui, role, label).is_some(),
            "missing row kind {kind}"
        );
    }
}

#[test]
fn enter_on_an_empty_message_field_sends_the_oldest_fixture_queue_item() {
    let mut store = app_core::fixtures::store();
    store.chats[0].working = true;
    store.chats[0].steering = false;
    store.chats[0].needs_you = false;
    store.chats[0].requests.clear();
    let mut view = ChatView::new(&store).unwrap();
    view.attach_files(&["report.pdf".into()]);
    view.apply(Action::Compose(ComposerAction::Submit(false)), &store);
    let mut build = |ui: &mut Ui| {
        if let Some(action) = view.frame(ui, &store) {
            view.apply(action, &store);
        }
    };
    let mut ui = crate::doc::frames(2, &mut build);
    let field = testing::find(&ui, Role::TextArea, "Message").unwrap();
    testing::click(
        &mut ui,
        (field.x + 12.0) as f64,
        (field.y + 12.0) as f64,
        &mut build,
    );
    testing::key(&mut ui, pxui::KeyCode::Enter, &mut build);
    assert!(view.composers[0].queue.is_empty());
    let files = &view.composers[0].sent[0].files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name(), "report.pdf");
}

#[test]
fn composer_names_the_permission_mode() {
    use app_core::store::{ConfigChoice, ConfigKind, ConfigRole, ConfigSetting};

    let mut store = app_core::fixtures::store();
    store.chats[0].config = vec![ConfigSetting {
        id: "mode".into(),
        name: "Permissions".into(),
        role: ConfigRole::Permissions,
        kind: ConfigKind::Choice {
            selected: 0,
            choices: vec![ConfigChoice {
                id: "full-access".into(),
                name: "Full access".into(),
                group: "".into(),
                unavailable: false,
                dangerous: true,
            }],
        },
    }];
    let mut view = ChatView::new(&store).unwrap();
    let ui = crate::doc::frames(2, &mut |ui| {
        view.frame(ui, &store);
    });
    assert!(testing::find(&ui, Role::Button, "Permissions: Full access").is_some());
}

#[test]
fn accepting_fixture_permission_emits_its_recorded_option_id() {
    let store = app_core::fixtures::store();
    let request = &store.chats[0].requests[0];
    let allow = request
        .options
        .iter()
        .find(|option| option.primary)
        .unwrap();
    let mut dock = Dock::default();
    dock.prepare(&store.chats[0].requests);
    let mut build = |ui: &mut Ui| {
        crate::kit::fit(ui);
        if let Some(action) = dock.draw(ui, &store.chats[0].requests, &Asker { agent: "Claude", scope: "", count: 1 }) {
            dock.apply(action, &store.chats[0].requests);
        }
    };
    let mut ui = crate::doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Label, "Allow Claude to run this command?").is_some());
    let button = testing::find(&ui, Role::Button, &allow.label).unwrap();
    testing::click(
        &mut ui,
        (button.x + button.w / 2.0) as f64,
        (button.y + button.h / 2.0) as f64,
        &mut build,
    );
    testing::frame(&mut ui, &[], &mut build);
    assert!(
        matches!(&dock.answers[..], [Answer::Permission { request_id, option_id }]
        if request_id == &request.id && option_id == &allow.id)
    );
}

#[test]
fn archived_chat_keeps_history_and_replaces_the_composer() {
    let store = app_core::fixtures::store();
    let mut view = ChatView::new(&store).unwrap();
    view.apply(Action::Select(1), &store);
    let mut draw = |ui: &mut Ui| {
        view.frame(ui, &store);
    };
    let mut ui = crate::doc::frames(1, &mut draw);
    ui.frame(&FrameIn::new(1200.0, 900.0), &mut draw).unwrap();
    assert!(testing::find(&ui, Role::Label, "Read-only").is_some());
    assert!(testing::find(&ui, Role::TextArea, "Message").is_none());
    assert!(testing::find(&ui, Role::Label, "Attachment").is_some());
}

#[test]
fn working_step_follows_the_last_message_in_the_list() {
    let mut store = app_core::fixtures::store();
    let chat = &mut store.chats[0];
    chat.items = vec![item(1, "agent_message_chunk", "Fixture reply")];
    chat.requests.clear();
    chat.working = true;
    store.sessions[0].conversation_state = "cloning".into();
    let mut view = ChatView::new(&store).unwrap();
    let ui = crate::doc::frames(3, &mut |ui| {
        view.frame(ui, &store);
    });
    let message = testing::find(&ui, Role::Label, "Fixture reply").unwrap();
    let step = testing::find(&ui, Role::Label, "Cloning").unwrap();
    let list = ui.rect(&view.scroll_handle().unwrap());
    assert!(message.y < step.y && step.y < message.y + message.h + 30.0);
    assert!(step.y < list.y + list.h);
}

#[test]
fn chat_panels_open_and_close_with_escape() {
    let store = app_core::fixtures::store();
    let mut view = ChatView::new(&store).unwrap();
    for (panel, role, label) in [
        (Panel::QuickLook, Role::Label, "Attached image"),
        (Panel::Goal, Role::Label, "Objective"),
    ] {
        view.apply(Action::OpenPanel(panel), &store);
        let mut build = |ui: &mut Ui| {
            if let Some(action) = view.frame(ui, &store) {
                view.apply(action, &store);
            }
        };
        let mut ui = crate::doc::frames(2, &mut build);
        assert!(testing::find(&ui, role, label).is_some(), "panel {panel:?}");
        testing::key(&mut ui, pxui::KeyCode::Escape, &mut build);
        assert!(view.panel.is_none(), "panel {panel:?}");
    }
}

#[test]
fn review_opens_a_recorded_file_and_escape_returns_to_chat() {
    let store = app_core::fixtures::store();
    let file = &store.chats[0].diffs[0];
    let mut view = ChatView::new(&store).unwrap();
    view.sync_route(
        &store,
        0,
        &SessionQuery {
            review: true,
            file: Some(file.path.clone()),
            ..Default::default()
        },
    );
    let mut build = |ui: &mut Ui| {
        if let Some(action) = view.frame(ui, &store) {
            view.apply(action, &store);
        }
    };
    let mut ui = crate::doc::frames(2, &mut build);
    assert!(testing::find(&ui, Role::Group, "Review changes").is_some());
    assert!(testing::find(&ui, Role::Button, &file.path).is_some());
    testing::key(&mut ui, pxui::KeyCode::Escape, &mut build);
    testing::frame(&mut ui, &[], &mut build);
    assert!(testing::find(&ui, Role::Group, "Review changes").is_none());
    assert!(view.review_scroll_handle().is_none());
}

#[test]
fn sign_in_card_offers_the_gateway_methods_and_selects_one() {
    use app_core::store::{Request, RequestKind, RequestOption};
    let request = Request {
        id: "claude".into(),
        kind: RequestKind::SignIn,
        title: "Sign in to continue this chat.".into(),
        options: [
            ("claudeai", "Claude account"),
            ("console", "Claude Console"),
        ]
        .into_iter()
        .map(|(id, label)| RequestOption {
            id: id.into(),
            label: label.into(),
            primary: true,
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    let settings = std::cell::RefCell::new(crate::settings::Settings::default());
    let mut picked = None;
    let mut build = |ui: &mut Ui| {
        picked = settings.borrow_mut().draw_chat_login(ui, &request, "chat", ("desk", "mac-mini")).or(picked.take());
    };
    let mut ui = crate::doc::frames(1, &mut build);
    assert!(testing::find(&ui, Role::Label, "Claude isn't signed in on mac-mini.").is_some());
    assert!(testing::find(&ui, Role::Button, "Claude account").is_some());
    let console = testing::find(&ui, Role::Button, "Claude Console").unwrap();
    testing::click(&mut ui, (console.x + console.w / 2.0) as f64, (console.y + console.h / 2.0) as f64, &mut build);
    assert_eq!(picked.as_deref(), Some("console"));
    // The refusal of the attempt lands in the card, which still offers the ways.
    let target = crate::settings::AgentTarget { harness: "claude".into(), node: Some("desk".into()) };
    settings.borrow_mut().set_chat_login("chat", &target);
    assert!(settings.borrow_mut().finish_sheet(Err(app_core::client::ErrorKind::Status(500).into())));
    let mut build = |ui: &mut Ui| { settings.borrow_mut().draw_chat_login(ui, &request, "chat", ("desk", "mac-mini")); };
    testing::frame(&mut ui, &[], &mut build);
    assert!(ui.a11y_nodes().iter().any(|node| ui.a11y_name_of(node).starts_with("Couldn't sign Claude in.")));
    assert!(testing::find(&ui, Role::Button, "Claude account").is_some());
}

#[test]
fn queue_editor_follows_the_message_after_an_earlier_delivery() {
    let mut composer = Composer::default();
    let delivered = std::cell::Cell::new(false);
    let mut saved = None;
    let mut build = |ui: &mut Ui| {
        ui.column(pxui::ui::Node::column(), |ui| {
            for &id in if delivered.get() { &["second"][..] } else { &["first", "second"][..] } {
                let row = Queued { key: id, text: id, images: 0, steering: false, editable: true, send_description: "Send queued message" };
                if let Some(QueueEdit::Save(text)) = composer.queue_row(ui, &row) { saved = Some((id, text)); }
            }
        });
    };
    let mut ui = crate::doc::frames(2, &mut build);
    let second = ui.a11y_nodes().iter().filter(|node| ui.a11y_name_of(node) == "Edit queued message").nth(1).unwrap().rect;
    testing::click(&mut ui, (second.x + second.w / 2.0).into(), (second.y + second.h / 2.0).into(), &mut build);
    delivered.set(true);
    testing::frame(&mut ui, &[], &mut build);
    let save = testing::find(&ui, Role::Button, "Save").unwrap();
    testing::click(&mut ui, (save.x + save.w / 2.0).into(), (save.y + save.h / 2.0).into(), &mut build);
    assert_eq!(saved, Some(("second", "second".into())));
}

#[test]
fn a_refused_queue_edit_reopens_with_the_attempted_text() {
    let mut composer = Composer::default();
    let description = "Send now adds the queued message to the current turn.";
    let row = Queued { key: "queue-1", text: "server prompt", images: 0, steering: false, editable: true, send_description: description };
    let ui = crate::doc::frames(2, &mut |ui| { composer.queue_row(ui, &row); });
    assert!(testing::find(&ui, Role::Button, description).is_some());
    composer.restore_queue_editor("queue-1".into(), "edited prompt".into());
    let ui = crate::doc::frames(2, &mut |ui| { composer.queue_row(ui, &row); });
    let field = ui.a11y_nodes().iter().find(|node| ui.a11y_name_of(node) == "Edit queued message").unwrap();
    assert_eq!(ui.a11y_value_of(field), Some("edited prompt"));
}

#[test]
fn recall_can_resume_at_the_same_step_after_older_prompts_arrive() {
    let mut composer = Composer::default();
    assert!(composer.recall(-1, ["recent"].into_iter()));
    assert!(!composer.recall(-1, ["recent", "recent"].into_iter()));
    assert_eq!(composer.input().0, "recent");
    assert!(composer.recall(-1, ["recent", "recent", "older"].into_iter()));
    assert_eq!(composer.input().0, "older");
}

#[test]
fn composer_context_offers_attach_and_pastes_into_the_message() {
    let mut composer = Composer::default();
    let mut build = |ui: &mut Ui| {
        let ask = Ask { attachments: true, ..Ask::default() };
        if let Some(edit) = composer.draw(ui, &ask, &mut |_| {}) { composer.edit(edit, &[], &[]); }
    };
    let mut ui = crate::doc::frames(2, &mut build);
    let field = testing::find(&ui, Role::TextArea, "Message").unwrap();
    super::super::context_click(&mut ui, field, &mut build);
    assert!(testing::find(&ui, Role::MenuItem, "Attach files").is_some());
    let paste = testing::find(&ui, Role::MenuItem, "Paste").unwrap();
    testing::click(&mut ui, (paste.x + paste.w / 2.0).into(), (paste.y + paste.h / 2.0).into(), &mut build);
    assert!(ui.paste_requested());
}
