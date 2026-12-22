use super::TerminalView;
use app_core::store::SessionRow;
use app_core::terminal::{GridSize, TermDamage, TerminalError, TerminalStatus};
use pxui::{Button, Handle, KeyCode, Mods, Ui, ui::Node};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelIntent {
    Toggle,
    /// Start a shell with the active chat as its parent.
    OpenChild,
    SelectChild(usize),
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
    open: bool,
    view: Option<TerminalView>,
    intent: Option<PanelIntent>,
    root: Option<Handle>,
    live_status: Option<TerminalStatus>,
    child: bool,
    children: Vec<SessionRow>,
    child_index: Option<usize>,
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
    }

    pub fn clear_view(&mut self) {
        self.view = None;
        self.root = None;
    }

    pub fn grid(&self, ui: &Ui) -> Option<GridSize> {
        let bounds = ui.rect(self.root.as_ref()?);
        let view = self.view.as_ref()?;
        (bounds.w > 0.0 && bounds.h > 0.0).then(|| view.grid_for(bounds.w, bounds.h))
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
            self.open = !self.open;
            self.intent = Some(PanelIntent::Toggle);
        }
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, full: bool) -> bool {
        let mut retry = None;
        let mut select = None;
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
                }
            });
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
                terminal: self.view.as_ref().map(|view| view.draw_fit(ui, true)),
                intent: None,
            }
        } else {
            let child_ready = self.live_status.map_or(self.view.is_some(), |status| {
                self.child && status == TerminalStatus::Ready
            });
            chat_panel(ui, self.open, self.view.as_ref(), child_ready)
        };
        let mut redraw = false;
        if let Some((view, root)) = self.view.as_mut().zip(panel.terminal.as_ref()) {
            redraw = view.set_selection(view.pointer_selection(ui, root));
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
                self.open = !self.open;
                self.intent = Some(PanelIntent::Toggle);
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
                    ui.column(Node::column().w(pxui::Size::Grow).h_px(304.0), |ui| {
                        root = Some(terminal.draw_fit(ui, true));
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
