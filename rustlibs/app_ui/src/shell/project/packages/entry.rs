use super::*;
use crate::shell::build_list::{MenuAt, press_point};
use pxui::ui::{Justify, Size};

#[derive(Default)]
pub(super) struct Menu {
    open: Option<(i64, MenuAt)>,
    pub anchor: Rect,
    return_focus: Option<i64>,
    pub offline: bool,
}

pub(super) struct Entry<'a> {
    pub index: usize,
    pub key: i64,
    pub name: &'a str,
    pub meta: &'a str,
    pub value: &'a str,
    pub account: bool,
    pub dim: bool,
    pub failed: bool,
}

pub(super) fn word(ui: &mut Ui, key: &'static str, label: &str, name: &str) -> pxui::Response {
    let mut press = kit::press(
        ui,
        key,
        if name.is_empty() { label } else { name },
        kit::FIT.h_px(*CTL).min_w(*CTL).align(Align::Center).justify(if kit::phone() { Justify::End } else { Justify::Start }),
        &pxui::Pressable::DEFAULT.focus_on_click(true).look(&kit::WASH),
        |ui, _| {
            crate::motion::live(ui, key_of(0, label), crate::motion::Move::Set, crate::motion::news(ui), |ui| {
                ui.label(label, if label == "Check again" { kit::SMALL.color(kit::TEXT2) } else { kit::SMALL.weight(700) });
            });
        },
    );
    let stamp = key_of(0, label) as u32;
    let was = ui.state(&press.handle, 0) as u64;
    let now = (ui.now() * 1000.) as u32;
    let changed = was as u32 != stamp;
    let first = was == 0 && key == "state";
    if changed {
        ui.set_state(&press.handle, (i64::from(if first { now.wrapping_sub(400) } else { now }) << 32) | i64::from(stamp));
    }
    press.clicked &= first || press.activated || label == "Undo" || (!changed && now.wrapping_sub((was >> 32) as u32) >= 400);
    press
}

pub(super) fn status(ui: &mut Ui, label: &str) {
    crate::motion::live(ui, key_of(0, label), crate::motion::Move::Set, crate::motion::news(ui), |ui| {
        ui.row(Node::row().w(Size::Grow).justify(if kit::phone() { Justify::End } else { Justify::Start }), |ui| {
            ui.label(label, kit::SMALL.color(kit::TEXT2));
        });
    });
}

pub(super) fn busy(ui: &mut Ui, label: &str, name: &str) -> pxui::Response {
    let press = kit::press(ui, "state", name, kit::FIT.h_px(*CTL).align(Align::Center), &pxui::Pressable::DEFAULT, |ui, _| {
        ui.column(Node::column().w_px(68.).gap(2.).align(if kit::phone() { Align::End } else { Align::Start }), |ui| {
            status(ui, label);
            let track = Node::row().w_px(64.).h_px(2.).flags(pxui::Flags::CLIP).look(pxui::theme::Look::NONE.fill(kit::ink(kit::PRESS)));
            ui.row(track, |ui| kit::running_ink(ui, 64.));
        });
    });
    if label != "Signing in" {
        ui.set_role(&press.handle, pxui::Role::Button, pxui::A11yStates::BUSY);
    }
    ui.set_state(&press.handle, -1);
    press
}

impl Entry<'_> {
    pub fn draw(
        &self,
        ui: &mut Ui,
        menu: &mut Menu,
        items: &[MenuItem<'_>],
        mut state: impl FnMut(&mut Ui) -> Option<pxui::Response>,
    ) -> (bool, Option<usize>) {
        let mut clicked = false;
        let mut chosen = None;
        let wide = crate::system::ledger::wide(ui);
        let phone = kit::phone();
        let height = if phone { 64. } else { 48. };
        ui.id(self.key, |ui| {
            let view = crate::motion::group(ui, "position", |ui| {
                let row = ui.node(
                    "entry",
                    Node::row()
                        .w(Size::Grow)
                        .h_px(height)
                        .gap(if phone { 8. } else { 12. })
                        .align(Align::Center)
                        .flags(crate::chat::CONTEXT_HIT),
                );
                let mut control = None;
                let from_menu = menu.return_focus == Some(self.key);
                if from_menu {
                    menu.return_focus = None;
                }
                let was_focused = ui.state(&row, 0) != 0;
                let mut at = menu.open.filter(|(key, _)| *key == self.key).map(|(_, at)| at);
                let hot = phone || ui.hovered(&row, true) || at.is_some();
                ui.within(&row, &mut |ui| {
                    ui.column(Node::column().w(Size::Grow), |ui| {
                        ui.label(self.name, kit::BODY.color(if self.dim { kit::TEXT2 } else { kit::TEXT }).grow().ellipsis());
                        let style = META.color(if self.failed { kit::DANGER } else { kit::TEXT2 }).grow().ellipsis();
                        if wide || self.failed || self.value.is_empty() {
                            ui.label(self.meta, style);
                        } else if self.value.contains('→') {
                            ui.label(self.value, style);
                        } else {
                            ui.label_fmt(format_args!("{} · {}", self.value, self.meta), style);
                        }
                    });
                    let cell = Node::row().align(Align::Center).h_px(*CTL).margin(pxui::geom::Edges::ZERO.b(if phone { 0. } else { 17.4 }));
                    if wide {
                        ui.row(cell.w_px(140.), |ui| {
                            if self.account && !self.value.is_empty() {
                                let account = kit::value(ui, "account", self.value, kit::SMALL.color(kit::TEXT2), *CTL);
                                ui.a11y_name(&account.handle, &text!("{} account: {}", self.name, self.value));
                                if account.clicked {
                                    menu.anchor = ui.rect(&account.handle);
                                    chosen = items.iter().position(|item| item.text == "Account…");
                                }
                            } else if let Some((old, new)) = self.value.split_once(" → ") {
                                let font = META.font(kit::MONO).size(13.);
                                ui.label_fmt(format_args!("{old} → "), font);
                                ui.label(new, font.color(kit::TEXT));
                            } else {
                                ui.label(self.value, META.font(kit::MONO).size(13.).grow().ellipsis());
                            }
                        });
                    }
                    if phone && menu.offline {
                        ui.row(cell.w(Size::Fit), |ui| {
                            control = state(ui);
                        });
                        return;
                    }
                    ui.row(if phone { cell.w_px(68.).justify(Justify::End) } else { cell.w_px(76.) }, |ui| {
                        control = state(ui);
                    });
                    ui.row(cell.w_px(*CTL), |ui| {
                        if items.is_empty() {
                            return;
                        }
                        let handoff = was_focused && control.is_none();
                        let more = kit::press(
                            ui,
                            "more",
                            &text!("More for {}", self.name),
                            cell.w_px(*CTL).justify(Justify::Center),
                            &pxui::Pressable::DEFAULT.look(&kit::WASH),
                            |ui, state| {
                                if hot || state.focused || handoff {
                                    ui.label("⋯", *kit::BODY);
                                }
                            },
                        );
                        if (handoff || from_menu) && !more.focused {
                            ui.focus_box(&more.handle);
                        }
                        if more.clicked
                            || (more.focused || control.as_ref().is_some_and(|c| c.focused))
                                && ui.key_pressed(pxui::KeyCode::F10, pxui::Mods::SHIFT)
                        {
                            at = Some(MenuAt::Under(ui.rect(&more.handle)));
                        }
                        if more.secondary {
                            at = Some(MenuAt::Point(press_point(ui, &more.handle)));
                        }
                    });
                });
                if let Some(control) = &control {
                    clicked = control.clicked;
                    if from_menu && items.is_empty() {
                        ui.focus_box(&control.handle);
                    }
                }
                ui.set_state(&row, i64::from(control.is_some_and(|c| ui.focused(&c.handle))));
                if items.is_empty() {
                    return;
                }
                if pxui::ui::context_clicked(&ui.signal(&row)) || ui.gesture(&row, &pxui::GestureOpts::DEFAULT.long_press()).long_pressed {
                    at = Some(MenuAt::Point(press_point(ui, &row)));
                }
                let Some(at) = at else {
                    return;
                };
                let result = match at {
                    MenuAt::Point(point) => kit::menu(ui, "actions", point, self.name, items),
                    MenuAt::Under(rect) => kit::menu_under(ui, "actions", rect, true, self.name, items),
                };
                menu.anchor = ui.rect(&row);
                chosen = result.chosen;
                if chosen.is_some() || result.dismissed && matches!(at, MenuAt::Under(_)) {
                    menu.return_focus = Some(self.key);
                }
                menu.open = (!result.dismissed && chosen.is_none()).then_some((self.key, at));
            });
            crate::motion::slide(ui, &view, self.index as f32 * height);
        });
        (clicked, chosen)
    }
}
