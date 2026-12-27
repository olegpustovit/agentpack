use super::*;
use crate::shell::build_list::{MenuAt, press_point};
use pxui::ui::{Justify, Size};

#[derive(Default)]
pub(super) struct Menu(Option<(i64, MenuAt)>, Rect);
impl Menu { pub fn anchor(&self) -> Rect { self.1 } }

pub(super) struct Entry<'a> {
    pub key: i64,
    pub name: &'a str,
    pub meta: &'a str,
    pub value: &'a str,
    pub dim: bool,
    pub failed: bool,
}

impl Entry<'_> {
    pub fn draw(&self, ui: &mut Ui, menu: &mut Menu, items: &[MenuItem<'_>], mut state: impl FnMut(&mut Ui)) -> Option<usize> {
        let mut chosen = None;
        let wide = crate::system::ledger::wide(ui);
        let phone = kit::phone();
        ui.id(self.key, |ui| {
            let row = ui.node("entry", Node::row().w(Size::Grow).h_px(if phone {64.} else {48.})
                .gap(if phone {8.} else {12.}).align(Align::Center).flags(crate::chat::CONTEXT_HIT));
            let mut at = menu.0.filter(|(key, _)| *key == self.key).map(|(_, at)| at);
            let hot = phone || ui.hovered(&row, true) || at.is_some();
            ui.within(&row, &mut |ui| {
                ui.column(Node::column().w(Size::Grow), |ui| {
                    ui.label(self.name, kit::BODY.color(if self.dim {kit::TEXT2} else {kit::TEXT}).grow().ellipsis());
                    let style = META.color(if self.failed {kit::DANGER} else {kit::TEXT2}).grow().ellipsis();
                    if wide || self.failed || self.value.is_empty() { ui.label(self.meta, style); }
                    else if self.value.contains('→') { ui.label(self.value, style); }
                    else { ui.label_fmt(format_args!("{} · {}", self.value, self.meta), style); }
                });
                let cell = Node::row().align(Align::Center).h_px(*CTL);
                if wide { ui.row(cell.w_px(140.), |ui| { ui.label(self.value, META.font(kit::MONO).size(12.).grow().ellipsis()); }); }
                ui.row(if phone {cell.min_w(68.).w(Size::Fit).justify(Justify::End)} else {cell.w_px(76.)}, |ui| state(ui));
                ui.row(cell.w_px(*CTL), |ui| {
                    if items.is_empty() { return; }
                    let seen = hot || ui.box_of_key("more").is_some_and(|h| ui.focused(&h));
                    let more = kit::press(ui, "more", &text!("More for {}", self.name), cell.w_px(*CTL).justify(Justify::Center), &pxui::Pressable::DEFAULT.look(&kit::WASH), |ui, _| if seen { ui.label("⋯", *kit::BODY); });
                    if more.clicked { at = Some(MenuAt::Under(ui.rect(&more.handle))); }
                    if more.secondary { at = Some(MenuAt::Point(press_point(ui, &more.handle))); }
                });
            });
            if items.is_empty() { return; }
            if pxui::ui::context_clicked(&ui.signal(&row)) || ui.gesture(&row, &pxui::GestureOpts::DEFAULT.long_press()).long_pressed {
                at = Some(MenuAt::Point(press_point(ui, &row)));
            }
            let Some(at) = at else { return; };
            let result = match at {
                MenuAt::Point(point) => kit::menu(ui, "actions", point, self.name, items),
                MenuAt::Under(rect) => kit::menu_under(ui, "actions", rect, true, self.name, items),
            };
            menu.1 = ui.rect(&row);
            chosen = result.chosen;
            menu.0 = (!result.dismissed && chosen.is_none()).then_some((self.key, at));
        });
        chosen
    }
}
