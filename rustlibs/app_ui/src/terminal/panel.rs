use super::TerminalView;
use app_core::terminal::TermDamage;
use pxui::{ui::Node, Button, Handle, KeyCode, Mods, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelIntent {
    Toggle,
    /// Start a shell with the active chat as its parent.
    OpenChild,
    /// Detach the active child shell and navigate to its full terminal view.
    OpenAsSession,
}

pub struct PanelFrame {
    pub terminal: Option<Handle>,
    pub intent: Option<PanelIntent>,
}

#[derive(Default)]
pub struct TerminalPane {
    open: bool,
    view: Option<TerminalView>,
    intent: Option<PanelIntent>,
}

impl TerminalPane {
    pub fn apply(&mut self, ui: &mut Ui, damage: &TermDamage) -> Result<(), pxui::Error> {
        if self.view.is_none() {
            self.view = Some(TerminalView::new(ui)?);
            self.open = true;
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

    pub(crate) fn draw(&mut self, ui: &mut Ui, full: bool) -> bool {
        let panel = if full {
            PanelFrame {
                terminal: self.view.as_ref().map(|view| view.draw(ui)),
                intent: None,
            }
        } else {
            chat_panel(ui, self.open, self.view.as_ref(), self.view.is_some())
        };
        let mut redraw = false;
        if let Some((view, root)) = self.view.as_mut().zip(panel.terminal) {
            redraw = view.set_selection(view.pointer_selection(ui, &root));
        }
        match panel.intent {
            Some(PanelIntent::Toggle) => {
                self.open = !self.open;
                true
            }
            Some(intent) => {
                self.intent = Some(intent);
                self.open = true;
                true
            }
            None => redraw,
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
    terminal: Option<&TerminalView>,
    child_ready: bool,
) -> PanelFrame {
    let mut intent = None;
    let mut root = None;
    if open {
        ui.id("chat-terminal", |ui| {
            ui.column(Node::column(), |ui| {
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
                if let Some(terminal) = terminal {
                    root = Some(terminal.draw(ui));
                }
            });
        });
    }
    if ui.key_pressed(KeyCode::Char(BACKQUOTE), Mods::CTRL.with(Mods::SHIFT)) {
        intent = Some(PanelIntent::OpenChild);
    } else if ui.key_pressed(KeyCode::Char('j'), COMMAND)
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
fn terminal_session_route_draws_a_full_view_and_clears_on_navigation() {
    use crate::{shell::Shell, Route};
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
