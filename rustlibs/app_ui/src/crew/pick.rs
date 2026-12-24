//! A word that opens its choices (web `sessions/picker.tsx`): at most seven, then type to filter.
use super::face::{face, Look as Character, Mood};
use crate::chat::popover::popover;
use crate::kit::{self, BODY, CTL, META, S};
use pxui::theme::{Look, States};
use pxui::ui::{Align, Edges, Node, Size};
use pxui::{Handle, KeyCode, Key, Label, Mods, Overlay, Point, Pressable, Rect, Ui};

pub(crate) struct Choice<'a> {
    pub label: &'a str,
    /// Quiet words at the row's end.
    pub detail: &'a str,
    pub look: Option<&'a Character>,
    pub disabled: bool,
}

impl<'a> Choice<'a> {
    pub fn new(label: &'a str) -> Self { Self { label, detail: "", look: None, disabled: false } }
}

/// The picker that is open; one at a time.
#[derive(Default)]
pub(crate) struct Open {
    key: Option<Key>,
    anchor: Rect,
    filter: String,
    /// The choice the arrows are on.
    at: Option<usize>,
    fresh: bool,
}

impl Open {
    /// The word the open or last list hangs from.
    pub fn anchor(&self) -> Rect { self.anchor }

    pub fn close(&mut self) { *self = Self { anchor: self.anchor, ..Self::default() }; }

    /// What is typed in `key`'s list while it is open.
    pub fn filter<K: Into<Key>>(&self, key: K) -> Option<&str> { (self.key == Some(key.into())).then_some(self.filter.trim()) }
}

const SHOWN: usize = 7;

/// Draws `value` underlined; pressed, it lists `items` under itself. Returns the one chosen.
pub(crate) fn picker<'a, K: Into<Key>>(ui: &mut Ui, key: K, open: &mut Open, name: &str, value: &str, style: Label, items: impl Iterator<Item = Choice<'a>> + Clone, current: Option<usize>) -> Option<usize> {
    picker_foot(ui, key, open, name, value, style, items, current, &[])
}

/// `picker` with quiet rows under its list, counted on from the last item.
#[allow(clippy::too_many_arguments)]
pub(crate) fn picker_foot<'a, K: Into<Key>>(ui: &mut Ui, key: K, open: &mut Open, name: &str, value: &str, style: Label, items: impl Iterator<Item = Choice<'a>> + Clone, current: Option<usize>, foot: &[&str]) -> Option<usize> {
    let key = key.into();
    let word = ui.pressable(key, kit::FIT.align(Align::Center), &Pressable::DEFAULT, |ui, _| {
        let text = ui.label(value, style);
        kit::underline(ui, &text, style);
    });
    ui.a11y_name(&word.handle, &text!("{name}: {value}"));
    kit_expanded(ui, &word.handle, open.key == Some(key));
    if word.clicked {
        *open = if open.key == Some(key) { Open::default() } else { Open { key: Some(key), fresh: true, ..Open::default() } };
        ui.request_frame();
    }
    if open.key != Some(key) { return None; }
    open.anchor = ui.rect(&word.handle);
    let mut pick = None;
    let window = ui.content_rect();
    // Under its word, or over it where the page ends sooner.
    let below = open.anchor.y + open.anchor.h + S[1];
    let total = items.clone().count();
    let h = (total.min(SHOWN) + foot.len()) as f32 * *CTL + 2.0 * S[1];
    let y = if h > window.h - below - S[3] && open.anchor.y > window.h - below { (open.anchor.y - S[1] - h).max(S[3]) } else { below };
    let w = 384.0f32.min(window.w - S[5]);
    let overlay = Overlay::DEFAULT.name(name).w_px(w).max_h_px((window.h - y - S[3]).min(480.0))
        .padding(0.0).at(Point::new(open.anchor.x.min(window.w - w - 5.0), y));
    let many = total > SHOWN;
    let needle = open.filter.trim().to_lowercase();
    let matched = || items.clone().enumerate().filter(|(_, item)| needle.is_empty() || item.label.to_lowercase().contains(&needle)).take(SHOWN);
    let enabled = || matched().filter(|(_, item)| !item.disabled).map(|(index, _)| index);
    let count = enabled().count();
    if count > 0 {
        for (code, first, step) in [(KeyCode::ArrowDown, 0, 1), (KeyCode::ArrowUp, count - 1, count - 1)] {
            if ui.key_pressed(code, Mods::NONE) { open.at = Some(open.at.map_or(first, |at| (at + step) % count)); }
        }
    }
    if ui.key_pressed(KeyCode::Enter, Mods::NONE) && !open.fresh { pick = enabled().nth(open.at.unwrap_or(0)); }
    let highlight = open.at.and_then(|at| enabled().nth(at));
    let still = popover(ui, "choices", &overlay, false, 1.0, |ui| {
        ui.column(Node::column().w(Size::Grow).pad_y(S[1] - 1.0).margin(Edges::new(-1.0, 0.0, -1.0, 0.0)), |ui| {
            if many {
                ui.column(Node::column().w(Size::Grow).pad_x(S[3]).padding(Edges::new(S[3], 0.0, S[3], S[1])), |ui| {
                    let field = kit::field(ui, "filter", &open.filter, &kit::Field { name: "Filter", placeholder: "Type to filter", underlined: true, grab: open.fresh, ..Default::default() });
                    if let Some(text) = field.changed { (open.filter, open.at) = (text, None); }
                });
            }
            for (index, item) in matched() {
                const LIT: States = States::of(Look::NONE.fill(kit::ink(kit::PRESS)));
                let row = ui.pressable(index as i64, Node::row().role(pxui::Role::ListItem).w(Size::Grow).min_h(*CTL).pad_x(S[3]).pad_y(S[1]).gap(S[2]).align(if item.look.is_some() { Align::Center } else { Align::Start }),
                    &Pressable::DEFAULT.look(if highlight == Some(index) { &LIT } else { &kit::WASH }).selected(current == Some(index)).disabled(item.disabled), |ui, _| {
                    if let Some(look) = item.look { face(ui, "face", look, "", 20.0, Mood::Idle); }
                    ui.label(item.label, BODY.weight(if current == Some(index) { 650 } else { 400 }).color(if item.disabled { kit::TEXT2 } else { kit::TEXT }).grow().ellipsis());
                    if !item.detail.is_empty() { ui.column(Node::column().w(Size::Fit).max_w(200.0), |ui| { ui.label(item.detail, META.ellipsis()); }); }
                });
                ui.a11y_name(&row.handle, item.label);
                if row.clicked { pick = Some(index); }
            }
            for (at, text) in foot.iter().enumerate() {
                let row = kit::press(ui, (total + at) as i64, text, Node::row().w(Size::Grow).min_h(*CTL).pad_x(S[3]).align(Align::Center), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label(text, BODY.color(kit::TEXT2)); });
                if row.clicked { pick = Some(total + at); }
            }
            if matched().next().is_none() && foot.is_empty() { ui.row(kit::FIT.pad_x(S[3]).pad_y(S[1]), |ui| { ui.label("Nothing matches.", *META); }); }
        });
    }).open;
    open.fresh = false;
    if pick.is_some() || !still { open.close(); }
    pick
}

fn kit_expanded(ui: &mut Ui, button: &Handle, open: bool) {
    let states = pxui::A11yStates::EXPANDABLE;
    ui.set_role(button, pxui::Role::Button, if open { states.with(pxui::A11yStates::EXPANDED) } else { states });
}
