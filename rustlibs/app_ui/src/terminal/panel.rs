use super::TerminalView;
use app_core::store::SessionRow;
use app_core::terminal::{GridSize, Key, TermDamage, TerminalError, TerminalStatus};
use pxui::{Button, Dialog, DialogButton, Handle, KeyCode, Label, Mods, Size, Split, Ui, ui::{self, Axis, Node, key_of}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelIntent {
    Toggle,
    /// Start a shell with the active chat as its parent.
    OpenChild,
    SelectChild(usize),
    CloseChild(usize),
    /// Detach the active child shell and navigate to its full terminal view.
    OpenAsSession,
    Retry,
}

pub struct PanelFrame {
    pub terminal: Option<Handle>,
    pub intent: Option<PanelIntent>,
}

#[derive(Default)]
pub struct TerminalPane {
    /// Its lines stay out of a screen reader's way.
    pub unread: bool,
    open: bool,
    view: Option<TerminalView>,
    intent: Option<PanelIntent>,
    root: Option<Handle>,
    live_status: Option<TerminalStatus>,
    child: bool,
    children: Vec<SessionRow>,
    child_index: Option<usize>,
    closing: Option<usize>,
    maximized: bool,
    ratio: Option<f32>,
    scroll_fraction: f32,
    scroll_touch: Option<(pxui::Touch, bool)>,
    accessory_key: Option<Key>,
    accessory_ctrl: bool,
}

impl TerminalPane {
    pub fn apply(&mut self, ui: &mut Ui, damage: &TermDamage) -> Result<(), pxui::Error> {
        if self.view.is_none() {
            self.view = Some(TerminalView::new(ui)?);
            self.open |= self.live_status.is_none();
        }
        if let Some(view) = &mut self.view {
            view.apply(ui, damage);
        }
        Ok(())
    }

    pub fn open(&self) -> bool {
        self.open
    }

    pub fn take_intent(&mut self) -> Option<PanelIntent> {
        self.intent.take()
    }

    pub fn set_live_status(&mut self, status: Option<TerminalStatus>) {
        self.live_status = status;
    }

    pub fn set_child(&mut self, child: bool) {
        self.child = child;
    }

    pub fn set_children(&mut self, children: Vec<SessionRow>, selected: Option<usize>) {
        self.children = children;
        self.child_index = selected;
        self.closing = None;
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.maximized = false;
        self.closing = None;
    }

    pub fn clear_view(&mut self) {
        self.view = None;
        self.root = None;
        self.scroll_touch = None;
        self.scroll_fraction = 0.0;
        self.accessory_key = None;
        self.accessory_ctrl = false;
    }

    pub fn grid(&self, ui: &Ui) -> Option<GridSize> {
        let bounds = ui.rect(self.root.as_ref()?);
        let view = self.view.as_ref()?;
        (bounds.w > 0.0 && bounds.h > 0.0).then(|| view.grid_for(bounds.w, bounds.h))
    }

    pub fn scroll(&mut self, ui: &mut Ui) -> Option<(i32, (u16, u16))> {
        let root = self.root?;
        let view = self.view.as_ref()?;
        let bounds = ui.rect(&root);
        let signal = ui.signal(&root);
        let (mut x, mut y) = signal.pointer;
        self.scroll_fraction += signal.scroll.1 * 3.0;
        // Some hosts report trackpad motion without a companion wheel event.
        if signal.scroll.1 == 0.0 && signal.hovered {
            if let Ok(unclaimed) = ui.routed_input(None) {
                for event in unclaimed.events().filter(|event| event.kind == pxui::Event::TRACKPAD_SCROLLED) {
                    self.scroll_fraction += event.y as f32 / super::ROW_HEIGHT;
                }
            }
        }
        let input = ui.routed_input(Some(root.box_key)).ok()?;
        for (index, _) in input.events().enumerate() {
            let Some(touch) = input.touch(index) else { continue };
            match touch.phase {
                0 => self.scroll_touch = Some((touch, false)),
                1 if let Some((previous, dragging)) = self.scroll_touch
                    && (previous.device, previous.finger) == (touch.device, touch.finger) =>
                {
                    let dx = touch.x - previous.x;
                    let dy = touch.y - previous.y;
                    if dragging || (dy.abs() >= 8.0 && dy.abs() > dx.abs()) {
                        self.scroll_fraction += dy as f32 / super::ROW_HEIGHT;
                        self.scroll_touch = Some((touch, true));
                        (x, y) = (touch.x as f32, touch.y as f32);
                    } else if dx.abs() >= 8.0 {
                        self.scroll_touch = None;
                    }
                }
                2 | 3 => self.scroll_touch = None,
                _ => (),
            }
        }
        let lines = self.scroll_fraction as i32;
        self.scroll_fraction -= lines as f32;
        (lines != 0).then(|| (lines, view.scroll_cell(x - bounds.x, y - bounds.y)))
    }

    pub fn take_accessory_key(&mut self) -> Option<Key> {
        self.accessory_key.take()
    }

    pub fn accessory_ctrl(&self) -> bool {
        self.accessory_ctrl
    }

    pub fn clear_accessory_ctrl(&mut self) {
        self.accessory_ctrl = false;
    }

    fn draw_accessory(&mut self, ui: &mut Ui) -> bool {
        let mut clicked = false;
        ui.row(Node::row().gap(4.0).wrap(), |ui| {
            for (id, label, name, key) in [
                ("esc", "Esc", "Escape", Some(Key::Escape)),
                ("tab", "Tab", "Tab", Some(Key::Tab)),
                ("ctrl", "Ctrl", "Control", None),
                ("left", "←", "Left arrow", Some(Key::Left)),
                ("up", "↑", "Up arrow", Some(Key::Up)),
                ("down", "↓", "Down arrow", Some(Key::Down)),
                ("right", "→", "Right arrow", Some(Key::Right)),
            ] {
                let button = Button::DEFAULT.name(name).selected(key.is_none() && self.accessory_ctrl);
                if ui.button(id, label, &button).clicked {
                    if let Some(key) = key {
                        self.accessory_key = Some(key);
                    } else {
                        self.accessory_ctrl = !self.accessory_ctrl;
                    }
                    clicked = true;
                }
            }
        });
        clicked
    }

    pub fn keys<'a>(&self, ui: &'a Ui) -> &'a [pxui::Event] {
        self.root.as_ref().map_or(&[], |root| ui.signal_keys(root))
    }

    pub fn composing_keys(&self) -> bool {
        self.view.as_ref().is_some_and(|view| view.composing_keys)
    }

    pub(crate) fn command(&mut self, child: bool) {
        if child {
            self.open = true;
            self.intent = Some(PanelIntent::OpenChild);
        } else {
            if self.open { self.hide(); } else { self.open = true; }
            self.intent = Some(PanelIntent::Toggle);
        }
    }

    /// A session that is a terminal: its toolbar and its screen.
    pub(crate) fn draw_session(&mut self, ui: &mut Ui, title: &str, place: &str) -> bool {
        ui.label(title, *crate::kit::TITLE);
        ui.label(place, *crate::kit::META);
        self.draw(ui, true)
    }

    pub(crate) fn draw_chat(&mut self, ui: &mut Ui, chat: &mut dyn FnMut(&mut Ui)) -> bool {
        if self.maximized {
            return self.draw(ui, false);
        }
        const SPLIT: Split = Split::DEFAULT.axis(Axis::Column).min_a(140.0).min_b(120.0);
        let region = ui.node("chat-with-terminal", Node::column().h(Size::Grow));
        // The transcript keeps its scroll and layout slots when a divider appears beside it.
        let mut chat = |ui: &mut Ui| ui.id(ui::Key::Resolved(key_of(region.box_key, "chat")), &mut *chat);
        let mut dirty = false;
        ui.within(&region, &mut |ui| {
            if !self.open {
                chat(ui);
                dirty = self.draw(ui, false);
                return;
            }
            let result = ui.split("chat-terminal-split", self.ratio.unwrap_or(0.61), &SPLIT, &mut chat, &mut |ui| {
                dirty = self.draw(ui, false);
            });
            if let Some(ratio) = result.ratio {
                self.ratio = Some(ratio);
                dirty = true;
            }
        });
        dirty
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, full: bool) -> bool {
        let mut retry = None;
        let mut select = None;
        let mut changed_layout = false;
        let can_close = self.live_status.is_none_or(|status| !matches!(status, TerminalStatus::ReadOnly | TerminalStatus::Failed(_)));
        if !full && self.open && !self.children.is_empty() {
            ui.row(Node::row().gap(6.0).wrap(), |ui| {
                for (index, row) in self.children.iter().enumerate() {
                    let name = if !row.title.is_empty() {
                        &row.title
                    } else if !row.name.is_empty() {
                        &row.name
                    } else {
                        &row.id
                    };
                    if ui
                        .button(
                            pxui::ui::key_of(0, &row.id),
                            name,
                            &Button::DEFAULT.selected(self.child_index == Some(index)),
                        )
                        .clicked
                        && self.child_index != Some(index)
                    {
                        select = Some(PanelIntent::SelectChild(index));
                    }
                    ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                        if ui.button("close-terminal", "Close", &Button::DEFAULT.name("Close terminal tab").disabled(!can_close)).clicked {
                            self.closing = Some(index);
                            changed_layout = true;
                        }
                    });
                }
            });
        }
        if let Some(index) = self.closing.filter(|index| *index < self.children.len()) {
            const BUTTONS: [DialogButton; 2] = [DialogButton::new("Cancel").cancel(), DialogButton::new("Close terminal").primary().danger()];
            let result = ui.dialog("terminal-close-confirm", "Close this terminal?", &BUTTONS, &Dialog::DEFAULT, &mut |ui| {
                ui.label("This ends the shell and any command still running in it.", Label::BODY);
            });
            if result.dismissed || result.chosen.is_some() {
                self.closing = None;
                changed_layout = true;
                if result.chosen == Some(1) { select = Some(PanelIntent::CloseChild(index)); }
            }
        }
        if !full && self.open && ui.button("maximize-terminal", if self.maximized { "Restore terminal size" } else { "Maximize terminal" }, &Button::DEFAULT).clicked {
            self.maximized = !self.maximized;
            changed_layout = true;
        }
        if full || self.open {
            match self.live_status {
                Some(TerminalStatus::Connecting) => {
                    ui.label("Connecting terminal", pxui::Label::CAPTION);
                }
                Some(TerminalStatus::Reconnecting) => {
                    ui.label("Reconnecting terminal", pxui::Label::CAPTION);
                }
                Some(TerminalStatus::ReadOnly) => {
                    ui.label("Read-only", pxui::Label::CAPTION);
                }
                Some(TerminalStatus::Exited) => {
                    ui.label("Exited", pxui::Label::CAPTION);
                }
                Some(TerminalStatus::Failed(error)) => {
                    ui.label(
                        if error == TerminalError::SignedOut {
                            "Sign in to use the terminal"
                        } else if error == TerminalError::NeedsUpdate {
                            "Needs update"
                        } else if matches!(
                            error,
                            TerminalError::Connect | TerminalError::Unavailable
                        ) {
                            "Offline"
                        } else {
                            "Failed"
                        },
                        pxui::Label::CAPTION,
                    );
                    if !matches!(error, TerminalError::SignedOut | TerminalError::NeedsUpdate)
                        && ui
                            .button("terminal-retry", "Retry", &Button::DEFAULT)
                            .clicked
                    {
                        retry = Some(PanelIntent::Retry);
                    }
                }
                _ => {}
            }
        }
        let panel = if full {
            PanelFrame {
                terminal: self.view.as_ref().map(|view| view.draw_fit(ui, true, !self.unread)),
                intent: None,
            }
        } else {
            let child_ready = self.live_status.map_or(self.view.is_some(), |status| {
                self.child && status == TerminalStatus::Ready
            });
            chat_panel(ui, self.open, self.view.as_ref().map(|view| (view, !self.unread)), child_ready)
        };
        let accessory = self.live_status == Some(TerminalStatus::Ready)
            && panel.terminal.is_some()
            && ui.content_rect().w < crate::shell::COMPACT_WIDTH
            && self.draw_accessory(ui);
        let mut redraw = accessory;
        if let Some((view, root)) = self.view.as_mut().zip(panel.terminal.as_ref()) {
            if accessory {
                ui.focus_box(root);
            }
            redraw |= view.set_selection(view.pointer_selection(ui, root));
            view.platform_input(
                ui,
                root,
                self.live_status
                    .is_none_or(|status| status == TerminalStatus::Ready),
            );
        }
        self.root = panel.terminal;
        match retry.or(select).or(panel.intent) {
            Some(PanelIntent::Toggle) => {
                self.command(false);
                true
            }
            Some(intent) => {
                self.intent = Some(intent);
                self.open = true;
                true
            }
            None => redraw || changed_layout,
        }
    }
}

const COMMAND: Mods = if cfg!(any(target_os = "macos", target_os = "ios")) {
    Mods::META
} else {
    Mods::CTRL
};
const BACKQUOTE: char = '`';

/// Place this below the active chat. The shell owns the open flag and dispatches the intent.
pub fn chat_panel(
    ui: &mut Ui,
    open: bool,
    terminal: Option<(&TerminalView, bool)>,
    child_ready: bool,
) -> PanelFrame {
    let mut intent = None;
    let mut root = None;
    if open {
        ui.id("chat-terminal", |ui| {
            ui.column(Node::column().h(Size::Grow), |ui| {
                ui.row(Node::row(), |ui| {
                    if ui.button("terminal-new", "New", &Button::DEFAULT).clicked {
                        intent = Some(PanelIntent::OpenChild);
                    }
                    if child_ready
                        && ui
                            .button("terminal-session", "Open as session", &Button::DEFAULT)
                            .clicked
                    {
                        intent = Some(PanelIntent::OpenAsSession);
                    }
                    if ui.button("terminal-hide", "Hide", &Button::DEFAULT).clicked {
                        intent = Some(PanelIntent::Toggle);
                    }
                });
                if let Some((terminal, read)) = terminal {
                    ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
                        root = Some(terminal.draw_fit(ui, true, read));
                    });
                }
            });
        });
    }
    if ui.key_pressed(KeyCode::Char(BACKQUOTE), Mods::CTRL.with(Mods::SHIFT)) {
        intent = Some(PanelIntent::OpenChild);
    } else if (ui.key_pressed(KeyCode::Char('j'), COMMAND)
        && !ui.key_pressed(KeyCode::Char('j'), COMMAND.with(Mods::SHIFT)))
        || ui.key_pressed(KeyCode::Char(BACKQUOTE), Mods::CTRL)
    {
        intent = Some(PanelIntent::Toggle);
    }
    PanelFrame {
        terminal: root,
        intent,
    }
}

#[test]
fn terminal_panel_toggles_and_requests_a_child_shell() {
    use input::Key;
    use pxui::{Event, Role};

    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let keys = [
        Event::key(Event::KEY_PRESSED, Key::Ctrl.code()),
        Event::key(Event::KEY_PRESSED, Key::KeyChar(BACKQUOTE).code()),
    ];
    let mut intent = None;
    pxui::testing::frame(&mut ui, &keys, &mut |ui| {
        intent = chat_panel(ui, false, None, false).intent;
    });
    assert_eq!(intent, Some(PanelIntent::Toggle));
    assert!(pxui::testing::find(&ui, Role::Button, "Hide").is_none());

    let new = [
        Event::key(Event::KEY_RELEASED, Key::KeyChar(BACKQUOTE).code()),
        Event::key(Event::KEY_PRESSED, Key::Shift.code()),
        Event::key(Event::KEY_PRESSED, Key::KeyChar(BACKQUOTE).code()),
    ];
    pxui::testing::frame(&mut ui, &new, &mut |ui| {
        intent = chat_panel(ui, true, None, true).intent;
    });
    assert_eq!(intent, Some(PanelIntent::OpenChild));
    assert!(pxui::testing::find(&ui, Role::Button, "Hide").is_some());
    let promote = pxui::testing::find(&ui, Role::Button, "Open as session").unwrap();
    pxui::testing::click(
        &mut ui,
        f64::from(promote.x + promote.w / 2.0),
        f64::from(promote.y + promote.h / 2.0),
        &mut |ui| {
            intent = chat_panel(ui, true, None, true).intent;
        },
    );
    assert_eq!(intent, Some(PanelIntent::OpenAsSession));
}

#[test]
fn terminal_panel_selects_an_existing_child() {
    let mut panel = TerminalPane::default();
    panel.command(false);
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    panel.set_children(
        ["Project shell", "Second shell"]
            .map(|name| SessionRow {
                id: name.into(),
                name: name.into(),
                ..SessionRow::default()
            })
            .into(),
        Some(0),
    );
    let draw = &mut |ui: &mut Ui| {
        panel.draw(ui, false);
    };
    pxui::testing::frame(&mut ui, &[], draw);
    let tab = pxui::testing::find(&ui, pxui::Role::Button, "Second shell").unwrap();
    pxui::testing::click(
        &mut ui,
        f64::from(tab.x + tab.w / 2.0),
        f64::from(tab.y + tab.h / 2.0),
        draw,
    );
    assert_eq!(panel.take_intent(), Some(PanelIntent::SelectChild(1)));
}

#[test]
fn terminal_panel_keeps_the_chat_layout_when_the_divider_toggles() {
    let mut panel = TerminalPane::default();
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let draw = |ui: &mut Ui, panel: &mut TerminalPane| {
        let mut transcript = None;
        pxui::testing::frame(ui, &[], &mut |ui| {
            panel.draw_chat(ui, &mut |ui| {
                transcript = Some(ui.node("transcript", Node::column().h(Size::Grow)));
            });
        });
        let transcript = transcript.unwrap();
        (transcript.box_key, transcript.box_slot, transcript.generation)
    };
    let closed = draw(&mut ui, &mut panel);
    panel.command(false);
    assert_eq!(draw(&mut ui, &mut panel), closed);
    panel.command(false);
    assert_eq!(draw(&mut ui, &mut panel), closed);
}

#[test]
fn terminal_panel_resizes_maximizes_and_confirms_a_tab_close() {
    use pxui::{Event, FrameIn, Role, testing};
    let mut panel = TerminalPane::default();
    panel.command(false);
    let _ = panel.take_intent();
    panel.set_children(vec![SessionRow { id: "fixture-shell".into(), name: "Project shell".into(), ..Default::default() }], Some(0));
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut frame = |ui: &mut Ui, events: &[Event]| {
        ui.frame(&FrameIn::new(900.0, 800.0).events(events), &mut |ui| {
            panel.draw_chat(ui, &mut |ui| { ui.label("Chat transcript", Label::BODY); });
        }).unwrap();
    };
    let locate = |ui: &Ui, role: Role| ui.a11y_nodes().iter().find(|node| node.is_role(role)).unwrap().rect;
    frame(&mut ui, &[]);
    let before = locate(&ui, Role::Splitter);
    let x = f64::from(before.x + before.w / 2.0);
    let y = f64::from(before.y + before.h / 2.0);
    frame(&mut ui, &[Event::pointer(Event::POINTER_PRESSED, 0, x, y)]);
    frame(&mut ui, &[Event::pointer(Event::POINTER_MOVED, 0, x, y - 100.0)]);
    frame(&mut ui, &[Event::pointer(Event::POINTER_RELEASED, 0, x, y - 100.0)]);
    frame(&mut ui, &[]);
    assert!(locate(&ui, Role::Splitter).y < before.y);
    for (name, chat_visible) in [("Maximize terminal", false), ("Restore terminal size", true), ("Close terminal tab", true), ("Close terminal", true)] {
        let rect = testing::find(&ui, Role::Button, name).unwrap();
        let (x, y) = (f64::from(rect.x + rect.w / 2.0), f64::from(rect.y + rect.h / 2.0));
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            frame(&mut ui, &[Event::pointer(kind, 0, x, y)]);
        }
        frame(&mut ui, &[]);
        assert_eq!(testing::find(&ui, Role::Label, "Chat transcript").is_some(), chat_visible);
    }
    assert_eq!(panel.take_intent(), Some(PanelIntent::CloseChild(0)));
}

#[test]
fn terminal_session_route_draws_a_full_view_and_clears_on_navigation() {
    use crate::{Route, shell::Shell};
    use app_core::{
        fixtures,
        terminal::{GridSize, Terminal},
    };
    use pxui::{Event, FrameIn, Role};

    let store = fixtures::store();
    let route = |index: usize| Route::Session {
        machine: store.sessions[index].node_id.clone(),
        id: store.sessions[index].id.clone(),
        filters: Default::default(),
    };
    let mut shell = Shell::new(Route::Sessions {
        filters: Default::default(),
    });
    let mut ui = pxui::doc::frames(1, &mut |_| {});
    let frame = FrameIn::new(1200.0, 800.0);
    ui.frame(&frame, &mut |ui| {
        shell.frame(ui, &store);
    })
    .unwrap();
    let row = pxui::testing::find(&ui, Role::Button, &store.sessions[5].name).unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let events = [Event {
            kind,
            x: f64::from(row.x + row.w / 2.0),
            y: f64::from(row.y + row.h / 2.0),
            ..Default::default()
        }];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&events), &mut |ui| {
            shell.frame(ui, &store);
        })
        .unwrap();
    }
    assert_eq!(shell.route, route(5));
    let mut terminal = Terminal::new(GridSize::DEFAULT);
    let mut damage = TermDamage::default();
    terminal.ingest(b"shell prompt");
    terminal.snapshot(&mut damage);
    shell.terminal.apply(&mut ui, &damage).unwrap();
    ui.frame(&frame, &mut |ui| {
        shell.frame(ui, &store);
    })
    .unwrap();
    assert!(
        pxui::testing::find(&ui, Role::Label, "shell prompt").is_some(),
        "accessible labels: {:?}",
        ui.a11y_nodes()
            .iter()
            .map(|node| (ui.a11y_name_of(node), node.rect))
            .collect::<Vec<_>>(),
    );
    assert!(pxui::testing::find(&ui, Role::Button, "Hide").is_none());
    let grid = shell.terminal.grid(&ui).unwrap();
    assert_ne!(grid, GridSize::DEFAULT);
    shell
        .terminal
        .set_live_status(Some(TerminalStatus::Failed(TerminalError::Connect)));
    ui.frame(&frame, &mut |ui| {
        shell.frame(ui, &store);
    })
    .unwrap();
    assert!(pxui::testing::find(&ui, Role::Button, "Retry").is_some());

    shell
        .terminal
        .set_live_status(Some(TerminalStatus::Failed(TerminalError::NeedsUpdate)));
    ui.frame(&frame, &mut |ui| {
        shell.frame(ui, &store);
    })
    .unwrap();
    assert!(pxui::testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(pxui::testing::find(&ui, Role::Button, "Retry").is_none());

    shell.navigate(route(0));
    shell
        .alerts
        .banner_info("Terminal connection is unavailable");
    ui.frame(&frame, &mut |ui| {
        assert!(!shell.frame(ui, &store));
    })
    .unwrap();
    assert!(pxui::testing::find(&ui, Role::Label, "shell prompt").is_none());
    assert!(pxui::testing::find(&ui, Role::Label, "Terminal connection is unavailable").is_some());
}

#[test]
fn terminal_view_routes_wheel_and_touch_to_scrollback() {
    use app_core::terminal::Terminal;
    use pxui::{Event, FrameIn, Str, Touch};

    let mut ui = Ui::new(&pxui::UiDesc::DEFAULT).unwrap();
    let mut pane = TerminalPane::default();
    let mut damage = TermDamage::default();
    Terminal::new(GridSize::DEFAULT).snapshot(&mut damage);
    pane.apply(&mut ui, &damage).unwrap();
    let mut frame = |events: &[Event]| {
        ui.frame(&FrameIn::new(380.0, 500.0).events(events), &mut |ui| { pane.draw(ui, true); }).unwrap();
        pane.scroll(&mut ui).map(|(lines, _)| lines)
    };
    assert_eq!(frame(&[]), None);
    assert_eq!(frame(&[
        Event::pointer(Event::POINTER_MOVED, 0, 90.0, 70.0),
        Event::pointer(Event::SCROLLED, 0, 0.0, 2.0),
    ]), Some(6));
    let mut trackpad = Event::pointer(Event::TRACKPAD_SCROLLED, 1, 0.0, -32.0);
    trackpad.value = 0.1;
    assert_eq!(frame(&[trackpad]), Some(-2));
    for (phase, y, expected) in [(0, 70.0, None), (1, 86.0, Some(1)), (2, 86.0, None)] {
        let packet = Touch::new(1, 1, [90.0, y], phase as f64, 1.0, phase);
        let mut event = Event::new(Event::TOUCH);
        event.text = Str { ptr: (&packet as *const Touch).cast(), len: size_of::<Touch>() };
        assert_eq!(frame(&[event]), expected);
    }
}

#[test]
fn compact_terminal_key_bar_latches_control_and_emits_keys() {
    use app_core::terminal::Terminal;
    use pxui::{Event, FrameIn, Role, testing};

    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let mut pane = TerminalPane::default();
    let mut damage = TermDamage::default();
    Terminal::new(GridSize::DEFAULT).snapshot(&mut damage);
    pane.set_live_status(Some(TerminalStatus::Ready));
    pane.apply(&mut ui, &damage).unwrap();
    let frame = |pane: &mut TerminalPane, ui: &mut Ui, events: &[Event]| {
        ui.frame(&FrameIn::new(390.0, 500.0).events(events), &mut |ui| { pane.draw(ui, true); }).unwrap();
    };
    frame(&mut pane, &mut ui, &[]);
    for (name, key) in [("Control", None), ("Escape", Some(Key::Escape)), ("Tab", Some(Key::Tab)), ("Left arrow", Some(Key::Left)), ("Up arrow", Some(Key::Up)), ("Down arrow", Some(Key::Down)), ("Right arrow", Some(Key::Right))] {
        let target = testing::find(&ui, Role::Button, name).unwrap();
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            let event = Event::pointer(kind, 0, (target.x + target.w / 2.0).into(), (target.y + target.h / 2.0).into());
            frame(&mut pane, &mut ui, &[event]);
        }
        assert_eq!(pane.take_accessory_key(), key);
        assert!(pane.accessory_ctrl());
    }
}
