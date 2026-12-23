//! The terminal under a chat and the terminal that is a session (web "terminal-panel.tsx", "terminal-pane.tsx").
use super::{TerminalView, BASE_FONT, FONTS, PANEL_FONT};
use crate::chat::popover::{menu, menu_height, Picked, Row};
use crate::kit::{self, ink, BG, BODY, CTL, HEAD, META, PRESS, S, SURFACE, TEXT, TEXT2};
use app_core::readers::session_actions::basename;
use app_core::store::SessionRow;
use app_core::terminal::{GridSize, Key, ShellPlace, TermDamage, TerminalError, TerminalStatus};
use pxui::ui::{Align, Edges, Justify, Look, Node, Overlay, Presentation, States};
use pxui::{Fill, Handle, KeyCode, Mods, Point, Pressable, Rect, Role, Size, Stroke, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelIntent {
    Toggle,
    /// Start a shell with the active chat as its parent.
    OpenChild(ShellPlace),
    SelectChild(usize),
    CloseChild(usize),
    /// Detach the active child shell and navigate to its full terminal view.
    OpenAsSession,
    Retry,
}

/// What the head of a terminal session was asked for.
pub(crate) enum Asked { Rename, Settings }

/// The chat a panel belongs to.
pub(crate) struct Host<'a> {
    pub machine: &'a str,
    pub directory: &'a str,
    pub worktree_of: Option<&'a str>,
    pub offline: bool,
    /// It is this machine that has no network.
    pub no_network: bool,
}

const PANEL_HEIGHT: f32 = 260.0;
const PANEL_MIN: f32 = 120.0;
const QUIET: States = States::of(Look::NONE).hover(Look::NONE.fill(ink(PRESS)));

#[derive(Default)]
pub struct TerminalPane {
    /// Its lines stay out of a screen reader's way.
    pub unread: bool,
    open: bool,
    view: Option<TerminalView>,
    intent: Option<PanelIntent>,
    reconnect: bool,
    root: Option<Handle>,
    /// Give the screen the keyboard once it shows.
    focus: bool,
    live_status: Option<TerminalStatus>,
    child: bool,
    children: Vec<SessionRow>,
    child_index: Option<usize>,
    closing: Option<usize>,
    maximized: bool,
    height: Option<f32>,
    drag: Option<(f32, f32)>,
    /// The New menu's anchor and its lit row.
    menu: Option<(Rect, Option<usize>)>,
    /// A session that is a terminal, not a chat's panel.
    full: bool,
    /// The text size chosen for sessions; without one the screen fits the window.
    zoom: Option<f32>,
    scroll_fraction: f32,
    scroll_touch: Option<(pxui::Touch, bool)>,
    accessory_key: Option<Key>,
    accessory_ctrl: bool,
}

impl TerminalPane {
    pub fn apply(&mut self, ui: &mut Ui, damage: &TermDamage) -> Result<(), pxui::Error> {
        if self.view.is_none() {
            self.view = Some(TerminalView::new(ui)?);
            self.focus = true;
            self.open |= self.live_status.is_none();
        }
        if let Some(view) = &mut self.view {
            view.apply(damage);
        }
        Ok(())
    }

    pub fn open(&self) -> bool {
        self.open
    }

    /// The panel's height and the sessions' text size, where chosen; none while the height is being dragged.
    pub fn sizes(&self) -> Option<[Option<f32>; 2]> { self.drag.is_none().then_some([self.height, self.zoom]) }

    pub fn set_sizes(&mut self, [height, zoom]: [Option<f32>; 2]) {
        self.height = height.filter(|height| *height >= PANEL_MIN);
        self.zoom = zoom.filter(|zoom| FONTS.contains(zoom));
    }

    pub fn take_intent(&mut self) -> Option<PanelIntent> {
        self.intent.take()
    }

    pub fn request_reconnect(&mut self) {
        self.reconnect = true;
        self.clear_view();
        self.set_live_status(Some(TerminalStatus::Connecting));
    }

    pub fn take_reconnect(&mut self) -> bool {
        std::mem::take(&mut self.reconnect)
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

    /// The grid the panel asks of its shell. A session keeps the grid of its host, and the text is sized to it.
    pub fn grid(&self, ui: &Ui) -> Option<GridSize> {
        if self.full { return None; }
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
        let line = view.cell.1;
        // Some hosts report trackpad motion without a companion wheel event.
        if signal.scroll.1 == 0.0 && signal.hovered {
            if let Ok(unclaimed) = ui.routed_input(None) {
                for event in unclaimed.events().filter(|event| event.kind == pxui::Event::TRACKPAD_SCROLLED) {
                    self.scroll_fraction += event.y as f32 / line;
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
                        self.scroll_fraction += dy as f32 / line;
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

    // The keys a phone's keyboard lacks.
    fn draw_accessory(&mut self, ui: &mut Ui) -> bool {
        let mut clicked = false;
        ui.row(Node::row().w(Size::Grow).pad_x(S[2]).pad_y(S[1]).gap(S[1]).wrap(), |ui| {
            for (id, label, name, key) in [
                ("esc", "Esc", "Escape", Some(Key::Escape)),
                ("tab", "Tab", "Tab", Some(Key::Tab)),
                ("ctrl", "Ctrl", "Control", None),
                ("left", "←", "Left arrow", Some(Key::Left)),
                ("up", "↑", "Up arrow", Some(Key::Up)),
                ("down", "↓", "Down arrow", Some(Key::Down)),
                ("right", "→", "Right arrow", Some(Key::Right)),
            ] {
                let word = zoom_button(ui, id, name, key.is_none() && self.accessory_ctrl, |ui, label_style| { ui.label(label, label_style); });
                if word {
                    if key.is_some() { self.accessory_key = key; } else { self.accessory_ctrl = !self.accessory_ctrl; }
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
            self.intent = Some(PanelIntent::OpenChild(ShellPlace::Chat));
        } else {
            if self.open { self.hide(); } else { self.open = true; }
            self.intent = Some(PanelIntent::Toggle);
        }
    }

    /// The panel covers the chat.
    pub(crate) fn maximized(&self) -> bool { self.open && self.maximized }

    /// A session that is a terminal: its head and its screen.
    pub(crate) fn draw_session(&mut self, ui: &mut Ui, title: &str, place: &str, can_rename: bool) -> (bool, Option<Asked>) {
        let phone = kit::phone();
        let (mut asked, mut dirty) = (None, false);
        self.full = true;
        ui.column(Node::column().w(Size::Grow).h(Size::Grow), |ui| {
            ui.row(Node::row().w(Size::Grow).align(Align::End).gap(S[3]).padding(Edges::new(*kit::MARGIN, S[4], *kit::MARGIN, S[2])), |ui| {
                ui.column(Node::column().w(Size::Grow), |ui| {
                    let head = HEAD.weight(600).line_height(if phone { 25.0 } else { 20.0 }).ellipsis().role(Role::Heading);
                    if can_rename {
                        let press = kit::press(ui, "rename", title, kit::FIT, &Pressable::DEFAULT, |ui, _| { ui.label(title, head); });
                        if press.clicked || (ui.focused(&press.handle) && ui.key_pressed(KeyCode::F2, Mods::NONE)) { asked = Some(Asked::Rename); }
                    } else {
                        ui.label(title, head);
                    }
                    if !place.is_empty() { ui.label(place, META.ellipsis()); }
                });
                if !phone { dirty |= self.draw_zoom(ui, false); }
            });
            if phone {
                let words = match (self.live_status, &self.view) {
                    (Some(TerminalStatus::Exited), Some(view)) => format!("Exited {}×{} host grid", view.columns, view.rows.len()),
                    (Some(TerminalStatus::ReadOnly), Some(view)) => format!("Read-only {}×{} host grid", view.columns, view.rows.len()),
                    (_, Some(view)) => format!("{}×{} host grid", view.columns, view.rows.len()),
                    _ => String::new(),
                };
                ui.column(Node::column().w(Size::Grow).pad_x(S[2]).pad_y(S[1]).gap(S[1]), |ui| {
                    ui.row(Node::row().w(Size::Grow).gap(S[1]).align(Align::Center), |ui| {
                        dirty |= self.draw_zoom(ui, true);
                        self.draw_keyboard(ui, BODY.color(TEXT2));
                    });
                    ui.row(Node::row().w(Size::Grow).justify(Justify::SpaceBetween), |ui| {
                        ui.label(&words, *META);
                        let link = kit::press(ui, "accessibility", "Accessibility", kit::FIT, &Pressable::DEFAULT, |ui, _| { ui.label("Accessibility", META.color(TEXT)); });
                        if link.clicked { asked = Some(Asked::Settings); }
                    });
                });
            }
            dirty |= self.draw_screen(ui);
        });
        (dirty, asked)
    }

    // Fit, smaller, the size in percent, larger and the plain size.
    fn draw_zoom(&mut self, ui: &mut Ui, phone: bool) -> bool {
        let size = self.view.as_ref().map_or(BASE_FONT, |view| view.font);
        let before = self.zoom;
        let group = ui.row(kit::FIT.h_px(*CTL).pad(S[0]).align(Align::Center).look(Look::NONE.fill(ink(SURFACE))).role(Role::Group), |ui| {
            if zoom_button(ui, "fit", "Fit", before.is_none(), |ui, label| { ui.label("Fit", label); }) { self.zoom = None; }
            let mut step = |ui: &mut Ui, key: &'static str, name: &str, text: &str, plus: bool| {
                let clicked = zoom_button(ui, key, name, false, |ui, label| {
                    if phone { ui.label(text, label); return; }
                    let icon = ui.node("icon", Node::DEFAULT.w_px(16.0).h_px(16.0));
                    ui.canvas(&icon, move |paint, rect| {
                        let (x, y) = (rect.x + 8.0, rect.y + 8.0);
                        let stroke = Stroke::new(ink(TEXT2)).width(1.33);
                        paint.line((x - 4.67, y), (x + 4.67, y), stroke);
                        if plus { paint.line((x, y - 4.67), (x, y + 4.67), stroke); }
                    });
                });
                if clicked { self.zoom = Some((size + if plus { 1.0 } else { -1.0 }).clamp(*FONTS.start(), *FONTS.end())); }
            };
            step(ui, "smaller", "Smaller", "A−", false);
            ui.row(kit::FIT.w_px(if phone { 35.0 } else { 30.0 }).justify(Justify::Center), |ui| { ui.label_fmt(format_args!("{}%", (size / BASE_FONT * 100.0).round()), *META); });
            step(ui, "larger", "Larger", "A+", true);
            if !phone && zoom_button(ui, "actual", "1:1", false, |ui, label| { ui.label("1:1", label); }) { self.zoom = Some(BASE_FONT); }
        });
        ui.a11y_name(&group, "Terminal zoom");
        self.zoom != before
    }

    /// The panel under the chat, "room" the height of both; also the keys that open and hide it.
    pub(crate) fn draw_panel(&mut self, ui: &mut Ui, host: &Host<'_>, room: f32) -> bool {
        self.full = false;
        let mut dirty = false;
        if self.open && kit::phone() {
            let view = ui.content_rect();
            let overlay = Overlay::DEFAULT.name("Terminal").w_px(view.w).max_h_px(view.h).present(Presentation::Bottom);
            let sheet = kit::modal(ui, "terminal-sheet", &overlay, |ui| {
                ui.column(Node::column().w(Size::Grow).h_px((view.h * 0.6).round()), |ui| dirty |= self.draw_shells(ui, host));
            });
            if !sheet.open { self.command(false); dirty = true; }
        } else if self.open {
            let h = if self.maximized { Size::Grow } else { Size::Px(self.height.unwrap_or(PANEL_HEIGHT).min((room - 120.0).max(PANEL_MIN))) };
            let panel = ui.stack(Node::stack().w(Size::Grow).h(h).look(Look::NONE.fill(ink(BG))).role(Role::Group), |ui| {
                ui.column(Node::column().w(Size::Grow).h(Size::Grow).padding(Edges::ZERO.t(2.0)), |ui| {
                    dirty |= self.draw_shells(ui, host);
                });
                if !self.maximized { dirty |= self.draw_edge(ui, room); }
            });
            ui.a11y_name(&panel, "Terminal panel");
            ui.canvas_over(&panel, |paint, rect| paint.fill(Rect::new(rect.x, rect.y, rect.w, 2.0), Fill::new(ink(TEXT))));
        }
        dirty |= self.draw_close(ui);
        let command = if ui.platform() == pxui::Platform::Apple { Mods::META } else { Mods::CTRL };
        let intent = if ui.key_pressed(KeyCode::Char('`'), Mods::CTRL.with(Mods::SHIFT)) { Some(true) }
            else if ui.key_pressed(KeyCode::Char('j'), command) && !ui.key_pressed(KeyCode::Char('j'), command.with(Mods::SHIFT)) || ui.key_pressed(KeyCode::Char('`'), Mods::CTRL) { Some(false) }
            else { None };
        if let Some(child) = intent { self.command(child); }
        dirty | intent.is_some()
    }

    // The tabs, the place of the shown shell and its screen.
    fn draw_shells(&mut self, ui: &mut Ui, host: &Host<'_>) -> bool {
        let mut dirty = self.draw_tabs(ui, host);
        if host.offline {
            kit::banner(ui, "offline", kit::Tone::Info, &if host.no_network { "This machine is offline. The shells come back when it reconnects.".into() } else { format!("{} is offline. Its shells come back when it reconnects.", host.machine) }, "");
            return dirty;
        }
        let directory = self.child_index.and_then(|index| self.children.get(index)).map_or(host.directory, |row| &row.directory);
        ui.row(Node::row().w(Size::Grow).pad_x(S[3]).pad_y(S[0]).gap(S[2]).align(Align::Center), |ui| {
            ui.label_fmt(format_args!("{} · {directory}", host.machine), META.wrap().grow());
            if kit::phone() { self.draw_keyboard(ui, META.color(TEXT2)); }
        });
        dirty |= self.draw_screen(ui);
        dirty
    }

    // A phone's keyboard opens for the shown screen.
    fn draw_keyboard(&self, ui: &mut Ui, label: pxui::Label) {
        if zoom_button(ui, "keyboard", "Keyboard", false, |ui, _| { ui.label("Keyboard", label); }) {
            if let Some(root) = &self.root { ui.focus_box(root); }
        }
    }

    // The panel's top edge: drag it, move it with the arrows, or reset it with Home or a double click.
    fn draw_edge(&mut self, ui: &mut Ui, room: f32) -> bool {
        let before = self.height;
        let edge = ui.pressable("resize", Node::DEFAULT.at(0.0, -2.0).w(Size::Grow).h_px(6.0), &Pressable::DEFAULT.focus_on_click(false), |_, _| {}).handle;
        ui.set_role(&edge, Role::Splitter, pxui::A11yStates::ENABLED);
        ui.a11y_name(&edge, "Resize terminal");
        let now = before.unwrap_or(PANEL_HEIGHT);
        let limit = |h: f32| h.min(room - 160.0).max(PANEL_MIN);
        let signal = ui.signal(&edge);
        if signal.pressed { self.drag = Some((signal.pointer.1, now)); }
        if let Some((y, h)) = self.drag.filter(|_| signal.dragging) { self.height = Some(limit(h + y - signal.pointer.1)); }
        if signal.released { self.drag = None; }
        if signal.hovered || signal.dragging { ui.request_cursor(pxui::ui::Cursor::VerticalResize); }
        if signal.double_clicked { self.height = None; }
        if ui.focused(&edge) {
            if ui.key_pressed(KeyCode::ArrowUp, Mods::NONE) { self.height = Some(limit(now + 16.0)); }
            if ui.key_pressed(KeyCode::ArrowDown, Mods::NONE) { self.height = Some(limit(now - 16.0)); }
            if ui.key_pressed(KeyCode::Home, Mods::NONE) { self.height = None; }
        }
        self.height != before
    }

    fn draw_tabs(&mut self, ui: &mut Ui, host: &Host<'_>) -> bool {
        let mut dirty = false;
        let can_close = self.live_status.is_none_or(|status| !matches!(status, TerminalStatus::ReadOnly | TerminalStatus::Failed(_)));
        let mut intent = None;
        ui.row(Node::row().w(Size::Grow).min_h(*CTL).pad_x(S[4]).gap(S[4]).align(Align::Center).look(Look::NONE.fill(ink(SURFACE))), |ui| {
            let tabs = ui.row(kit::FIT.gap(1.0).role(Role::TabList), |ui| {
                for (index, row) in self.children.iter().enumerate() {
                    let on = self.child_index == Some(index);
                    let name = shell_name(row);
                    ui.id(pxui::ui::key_of(0, &row.id), |ui| {
                        let over = ui.pressable("tab", kit::FIT.h_px(small()).max_w(220.0).padding(Edges::new(S[2], 0.0, S[1], 0.0)).align(Align::Center), &Pressable::DEFAULT.look(&QUIET).selected(on).focus_on_click(false), |ui, state| {
                            ui.label(name, if on { META.weight(700).color(TEXT) } else { META.ellipsis() });
                            if row.worktree_of.is_some() { ui.label(" · worktree", *META); }
                            let looks = if on || state.hovered { &QUIET } else { const { &States::of(Look::NONE.opacity(0.0)) } };
                            let close = kit::press(ui, "close", &text!("Close {name} terminal"), kit::FIT.w_px(small()).h_px(small()).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(looks).disabled(!can_close || host.offline), |ui, _| {
                                ui.label("×", if on { META.weight(700) } else { *META });
                            });
                            if close.clicked { self.closing = Some(index); dirty = true; }
                        });
                        ui.set_role(&over.handle, Role::Tab, if on { pxui::A11yStates::SELECTED } else { pxui::A11yStates::ENABLED });
                        ui.a11y_name(&over.handle, name);
                        if over.clicked && !on && self.closing.is_none() { intent = Some(PanelIntent::SelectChild(index)); }
                    });
                }
            });
            ui.a11y_name(&tabs, "Terminals");
            let shown = self.menu.is_some();
            let looks = if shown { const { &States::of(Look::NONE.fill(ink(PRESS))) } } else { &QUIET };
            let new = kit::press(ui, "new", "New terminal", kit::FIT.h_px(small()).padding(Edges::new(S[1], 0.0, S[0], 0.0)).align(Align::Center), &Pressable::DEFAULT.look(looks).disabled(host.offline), |ui, _| { ui.label("New", *META); });
            if new.clicked { self.menu = if shown { None } else { Some((ui.rect(&new.handle), None)) }; dirty = true; }
            ui.node("space", Node::DEFAULT.w(Size::Grow).h_px(1.0));
            let word = |ui: &mut Ui, key: &'static str, text: &str, name: &str| {
                let word = kit::text_button(ui, key, text, META.weight(700).color(TEXT), TEXT, *CTL, true);
                ui.a11y_name(&word.handle, name);
                word.clicked
            };
            if !kit::phone() && word(ui, "maximize", if self.maximized { "Restore" } else { "Maximize" }, if self.maximized { "Restore terminal" } else { "Maximize terminal" }) {
                self.maximized = !self.maximized;
                self.focus = true;
                dirty = true;
            }
            if word(ui, "hide", "Hide", "Hide terminal") { intent = Some(PanelIntent::Toggle); }
        });
        if let Some((anchor, lit)) = &mut self.menu {
            let title = format!("New terminal on {}", host.machine);
            let shell = |text, note, keys, place| Row::Item { text, note, checked: None, keys, danger: false, off: false, action: PanelIntent::OpenChild(place) };
            let ready = self.child && self.live_status == Some(TerminalStatus::Ready);
            let rows = [
                Row::Head { text: &title, pad: Edges::new(S[3], 3.5, S[3], 6.5), weight: 500 },
                shell(basename(host.directory), if host.worktree_of.is_some() { "this chat’s worktree" } else { "this chat’s folder" }, "⌃⇧`", ShellPlace::Chat),
                shell(basename(host.worktree_of.unwrap_or(host.directory)), "main folder", "", ShellPlace::Main),
                shell("~", "home folder", "", ShellPlace::Home),
                Row::Gap(4.0),
                Row::Item { text: "Open as session", note: "", checked: None, keys: "", danger: false, off: !ready, action: PanelIntent::OpenAsSession },
            ];
            // Under the button when a maximized panel leaves no room over it.
            let h = menu_height(&rows);
            let bottom = if anchor.y - 4.0 - S[3] < h { anchor.y + anchor.h + 4.0 + h } else { anchor.y - 4.0 };
            match menu(ui, "terminal-menu", "New terminal", Point::new(anchor.x, bottom), 0.0, 288.0, false, &rows, lit) {
                Picked::Row(next) => { intent = Some(next); self.menu = None; }
                Picked::Closed => { self.menu = None; dirty = true; }
                Picked::Nothing => {}
            }
        }
        match intent {
            Some(PanelIntent::Toggle) => self.command(false),
            Some(intent) => self.intent = Some(intent),
            None => return dirty,
        }
        true
    }

    fn draw_close(&mut self, ui: &mut Ui) -> bool {
        let Some((index, row)) = self.closing.and_then(|index| Some((index, self.children.get(index)?))) else { return false };
        let title = format!("Close {} terminal?", shell_name(row));
        match kit::confirm(ui, "terminal-close-confirm", &title, "Closing the shell ends any command running in it.", "Close terminal", true) {
            kit::Answer::Open => return false,
            kit::Answer::Confirmed => self.intent = Some(PanelIntent::CloseChild(index)),
            kit::Answer::Cancelled => {}
        }
        self.closing = None;
        true
    }

    // What keeps the screen from typing, then the screen.
    fn draw_screen(&mut self, ui: &mut Ui) -> bool {
        let mut retry = false;
        let status = self.live_status;
        match status {
            Some(TerminalStatus::Failed(TerminalError::NeedsUpdate)) => { kit::banner(ui, "terminal-status", kit::Tone::Warn, "Needs update", ""); }
            Some(TerminalStatus::Failed(TerminalError::SignedOut)) => { kit::banner(ui, "terminal-status", kit::Tone::Danger, "Sign in to use the terminal", ""); }
            Some(TerminalStatus::Failed(_)) => retry = kit::banner(ui, "terminal-status", kit::Tone::Danger, "Couldn't attach to this terminal", "Retry"),
            Some(TerminalStatus::ReadOnly) if !self.full => { kit::banner(ui, "terminal-status", kit::Tone::Info, "Start a new session to enable shared input.", ""); }
            _ => {}
        }
        let full = self.full;
        let stage = self.root.as_ref().map(|root| ui.rect(root)).filter(|rect| rect.w > 0.0);
        let mut dirty = false;
        ui.stack(Node::stack().w(Size::Grow).h(Size::Grow).padding(Edges::new(S[2], S[1], 0.0, 0.0)), |ui| {
            let Some(view) = &mut self.view else {
                self.root = None;
                if matches!(status, Some(TerminalStatus::Connecting | TerminalStatus::Reconnecting)) {
                    let bar = ui.node("loading", Node::DEFAULT.w(Size::Pct(0.75)).h_px(12.0).margin(Edges::ZERO.t(S[1])).look(Look::NONE.fill(ink(SURFACE))).role(Role::StatusBar));
                    ui.a11y_name(&bar, "Loading terminal");
                }
                return;
            };
            let font = if !full { PANEL_FONT } else if let Some(zoom) = self.zoom { zoom } else {
                let floor = if kit::phone() { 9.0 } else { *FONTS.start() };
                stage.map_or(BASE_FONT, |rect| view.fit(ui, [rect.w, rect.h], floor))
            };
            // The text is sized to a stage that was measured in the frame before.
            dirty |= stage.is_none() || view.font != font;
            view.prepare(ui, font);
            let root = view.draw_lines(ui, !self.unread);
            // A phone's keyboard waits for a tap.
            if std::mem::take(&mut self.focus) && !kit::phone() { ui.focus_box(&root); dirty = true; }
            self.root = Some(root);
        });
        if full && !kit::phone() {
            let words = match status { Some(TerminalStatus::Exited) => "Exited", Some(TerminalStatus::ReadOnly) => "Start a new session to enable shared input.", _ => "" };
            if !words.is_empty() {
                ui.row(Node::row().w(Size::Grow).justify(Justify::Center).pad_y(S[1]), |ui| { ui.label(words, META.color(TEXT)); });
            }
        }
        // The keys a phone's keyboard lacks, while it types here.
        let typing = kit::phone() && status == Some(TerminalStatus::Ready) && self.root.as_ref().is_some_and(|root| ui.focused(root));
        let accessory = typing && self.draw_accessory(ui);
        if let Some((view, root)) = self.view.as_mut().zip(self.root.as_ref()) {
            if accessory { ui.focus_box(root); }
            dirty |= view.set_selection(view.pointer_selection(ui, root));
            view.platform_input(ui, root, status.is_none_or(|status| status == TerminalStatus::Ready));
        }
        if retry { self.intent = Some(PanelIntent::Retry); }
        dirty | accessory | retry
    }
}

fn shell_name(row: &SessionRow) -> &str { if &*row.title == "Home" { "~" } else { basename(&row.directory) } }

// "--ctl-h-sm": the height of the small controls here.
fn small() -> f32 { if kit::phone() { 44.0 } else { 24.0 } }

// A small button of the zoom group; "on" lifts it out of the track.
fn zoom_button(ui: &mut Ui, key: &'static str, name: &str, on: bool, mut f: impl FnMut(&mut Ui, pxui::Label)) -> bool {
    let looks = if on { const { &States::of(Look::NONE.fill(ink(BG))) } } else { const { &States::of(Look::NONE) } };
    // Pressed while the terminal is typed in, it leaves the keyboard there.
    let press = kit::press(ui, key, name, kit::FIT.flags(pxui::ui::Flags::KEEP_FOCUS).h_px(small()).min_w(small()).pad_x(S[2]).align(Align::Center).justify(Justify::Center), &Pressable::DEFAULT.look(looks).selected(on).focus_on_click(false), |ui, _| {
        f(ui, if on { META.color(TEXT) } else { *META });
    });
    press.clicked
}

#[cfg(test)]
const CHAT: Host<'_> = Host { machine: "cube", directory: "/work/demo", worktree_of: None, offline: false, no_network: false };

#[cfg(test)]
fn open_panel(names: &[&str]) -> TerminalPane {
    let mut panel = TerminalPane::default();
    panel.command(false);
    let _ = panel.take_intent();
    panel.set_children(names.iter().map(|name| SessionRow { id: (*name).into(), directory: format!("/work/{name}").into(), ..SessionRow::default() }).collect(), Some(0));
    panel
}

#[cfg(test)]
fn frame(ui: &mut Ui, panel: &mut TerminalPane, events: &[pxui::Event]) {
    ui.frame(&pxui::FrameIn::new(900.0, 700.0).events(events), &mut |ui| { panel.draw_panel(ui, &CHAT, 700.0); }).unwrap();
}

#[cfg(test)]
fn press(ui: &mut Ui, panel: &mut TerminalPane, role: Role, name: &str) {
    use pxui::Event;
    let rect = pxui::testing::find(ui, role, name).unwrap_or_else(|| panic!("no {name}"));
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] { frame(ui, panel, &[Event::pointer(kind, 0, (rect.x + rect.w / 2.0).into(), (rect.y + rect.h / 2.0).into())]); }
    frame(ui, panel, &[]);
}

#[test]
fn terminal_panel_toggles_and_requests_a_child_shell() {
    use input::Key;
    use pxui::Event;

    let mut ui = crate::doc::frames(1, &mut |_| {});
    let mut panel = TerminalPane::default();
    let backquote = Key::KeyChar('`').code();
    frame(&mut ui, &mut panel, &[Event::key(Event::KEY_PRESSED, Key::Ctrl.code()), Event::key(Event::KEY_PRESSED, backquote)]);
    assert_eq!(panel.take_intent(), Some(PanelIntent::Toggle));
    assert!(panel.open());

    let new = [Event::key(Event::KEY_RELEASED, backquote), Event::key(Event::KEY_PRESSED, Key::Shift.code()), Event::key(Event::KEY_PRESSED, backquote)];
    frame(&mut ui, &mut panel, &new);
    assert_eq!(panel.take_intent(), Some(PanelIntent::OpenChild(ShellPlace::Chat)));

    let mut panel = open_panel(&["Project shell"]);
    panel.set_child(true);
    panel.set_live_status(Some(TerminalStatus::Ready));
    let mut ui = crate::doc::frames(1, &mut |_| {});
    frame(&mut ui, &mut panel, &[]);
    press(&mut ui, &mut panel, Role::Button, "New terminal");
    press(&mut ui, &mut panel, Role::MenuItem, "Open as session");
    assert_eq!(panel.take_intent(), Some(PanelIntent::OpenAsSession));
    press(&mut ui, &mut panel, Role::Button, "Hide terminal");
    assert_eq!(panel.take_intent(), Some(PanelIntent::Toggle));
    assert!(!panel.open());
}

#[test]
fn terminal_panel_selects_an_existing_child() {
    let mut panel = open_panel(&["Project shell", "Second shell"]);
    let mut ui = crate::doc::frames(1, &mut |_| {});
    frame(&mut ui, &mut panel, &[]);
    press(&mut ui, &mut panel, Role::Tab, "Second shell");
    assert_eq!(panel.take_intent(), Some(PanelIntent::SelectChild(1)));
}

#[test]
fn terminal_panel_resizes_maximizes_and_confirms_a_tab_close() {
    use pxui::Event;
    let mut panel = open_panel(&["Project shell"]);
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    frame(&mut ui, &mut panel, &[]);
    let edge = pxui::testing::find(&ui, Role::Splitter, "Resize terminal").unwrap();
    let (x, y) = (f64::from(edge.x + edge.w / 2.0), f64::from(edge.y + edge.h / 2.0));
    for (kind, up) in [(Event::POINTER_PRESSED, 0.0), (Event::POINTER_MOVED, 100.0), (Event::POINTER_RELEASED, 100.0)] {
        frame(&mut ui, &mut panel, &[Event::pointer(kind, 0, x, y - up)]);
    }
    assert_eq!(panel.height, Some(PANEL_HEIGHT + 100.0));
    press(&mut ui, &mut panel, Role::Button, "Maximize terminal");
    assert!(panel.maximized());
    press(&mut ui, &mut panel, Role::Button, "Restore terminal");
    assert!(!panel.maximized());
    press(&mut ui, &mut panel, Role::Button, "Close Project shell terminal");
    assert_eq!(panel.take_intent(), None);
    // Enter answers with Cancel, never with what the dialog warns about.
    for kind in [Event::KEY_PRESSED, Event::KEY_RELEASED] { frame(&mut ui, &mut panel, &[Event::key(kind, input::Key::Enter.code())]); }
    frame(&mut ui, &mut panel, &[]);
    assert!(panel.closing.is_none() && panel.take_intent().is_none());
    press(&mut ui, &mut panel, Role::Button, "Close Project shell terminal");
    press(&mut ui, &mut panel, Role::Button, "Close terminal");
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
    let mut ui = crate::doc::frames(1, &mut |_| {});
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
    assert!(pxui::testing::find(&ui, Role::Button, "Hide terminal").is_none());
    assert_eq!(shell.terminal.grid(&ui), None, "a session keeps its host's grid");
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

    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    let mut pane = TerminalPane::default();
    let mut damage = TermDamage::default();
    Terminal::new(GridSize::DEFAULT).snapshot(&mut damage);
    pane.apply(&mut ui, &damage).unwrap();
    let mut frame = |events: &[Event]| {
        ui.frame(&FrameIn::new(380.0, 500.0).events(events), &mut |ui| { crate::kit::fit(ui); pane.draw_session(ui, "Shell", "", false); }).unwrap();
        pane.scroll(&mut ui).map(|(lines, _)| lines)
    };
    // The text is sized to a stage measured in the frame before.
    for _ in 0..2 { assert_eq!(frame(&[]), None); }
    assert_eq!(frame(&[
        Event::pointer(Event::POINTER_MOVED, 0, 90.0, 150.0),
        Event::pointer(Event::SCROLLED, 0, 0.0, 2.0),
    ]), Some(6));
    let mut trackpad = Event::pointer(Event::TRACKPAD_SCROLLED, 1, 0.0, -32.0);
    trackpad.value = 0.1;
    assert_eq!(frame(&[trackpad]), Some(-2), "32 px in lines of the built-in font");
    for (phase, y, expected) in [(0, 150.0, None), (1, 172.0, Some(1)), (2, 172.0, None)] {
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
        ui.frame(&FrameIn::new(390.0, 500.0).events(events), &mut |ui| { crate::kit::fit(ui); pane.draw_session(ui, "Shell", "", false); }).unwrap();
    };
    for _ in 0..2 { frame(&mut pane, &mut ui, &[]); }
    assert!(testing::find(&ui, Role::Button, "Escape").is_none(), "the keys wait for the terminal to be tapped");
    let root = pane.root.clone().unwrap();
    ui.focus_box(&root);
    for _ in 0..2 { frame(&mut pane, &mut ui, &[]); }
    for (name, key) in [("Control", None), ("Escape", Some(Key::Escape)), ("Tab", Some(Key::Tab)), ("Left arrow", Some(Key::Left)), ("Up arrow", Some(Key::Up)), ("Down arrow", Some(Key::Down)), ("Right arrow", Some(Key::Right))] {
        let target = testing::find(&ui, Role::Button, name).unwrap();
        for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
            let event = Event::pointer(kind, 0, (target.x + target.w / 2.0).into(), (target.y + target.h / 2.0).into());
            frame(&mut pane, &mut ui, &[event]);
        }
        assert_eq!(pane.take_accessory_key(), key, "{name}");
        assert!(pane.accessory_ctrl(), "{name} {target:?}");
    }
}
