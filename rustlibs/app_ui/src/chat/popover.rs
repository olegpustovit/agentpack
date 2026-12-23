//! Ringed sheets, and the menus with headings the kit's plain menu cannot draw (web "overlays.tsx" menu parts).
use crate::kit::{self, ink, BODY, CTL, META, S, TEXT, TEXT2};
use pxui::theme::ColorToken;
use pxui::ui::{Edges, Justify, Look, Node, Overlay, Size, States};
use pxui::{KeyCode, Mods, Point, Pressable, Response, Role, Stroke, Ui};

#[derive(Clone, Copy)]
pub(crate) enum Row<'a, A> {
    Head { text: &'a str, pad: Edges, weight: u16 },
    Gap(f32),
    Item { text: &'a str, note: &'a str, keys: &'a str, checked: Option<bool>, danger: bool, off: bool, action: A },
    More { text: &'a str, open: bool, action: A },
}

pub(crate) enum Picked<A> {
    Nothing,
    Row(A),
    Closed,
}

impl<'a, A: Copy> Row<'a, A> {
    pub fn head(text: &'a str) -> Self { Self::Head { text, pad: Edges::new(11.0, S[1], 11.0, S[0]), weight: 600 } }

    fn height(&self) -> f32 {
        match self { Self::Head { pad, .. } => pad.t + pad.b + if kit::phone() { 21.0 } else { 17.4 }, Self::Gap(h) => *h, _ => *CTL }
    }

    fn action(&self) -> Option<A> {
        match self {
            Self::Item { off: false, action, .. } | Self::More { action, .. } => Some(*action),
            _ => None,
        }
    }
}

fn menu_metrics<'a, A: Copy + 'a>(ui: &mut Ui, rows: &impl Fn(&mut dyn FnMut(Row<'a, A>)), min_w: f32) -> (f32, f32, usize) {
    let mut text = ui.text_service();
    let (mut width, mut height, mut count) = (min_w, 4.0, 0);
    rows(&mut |row| {
        height += row.height();
        count += 1;
        let row_width = match row {
            Row::Item { text: label, note, checked, keys, .. } => text.width(label, *BODY, None).unwrap_or(0.0) + 28.0
                + if note.is_empty() { 0.0 } else { text.width(note, *BODY, None).unwrap_or(0.0) + 3.0 }
                + if checked.is_some() { 18.0 } else { 0.0 }
                + if keys.is_empty() { 0.0 } else { text.width(keys, *META, None).unwrap_or(0.0) + S[1] },
            Row::More { text: label, .. } => text.width(label, *BODY, None).unwrap_or(0.0) + 52.0,
            Row::Head { text: label, weight, .. } => text.width(label, META.weight(weight), None).unwrap_or(0.0) + 26.0,
            Row::Gap(_) => 0.0,
        };
        width = width.max(row_width.ceil());
    });
    (width.min(512.0), height.min(448.0), count)
}

/// A ringed sheet, "pad" inside. The stroke only picks the theme's popup look over its panel look.
pub(crate) fn popover(ui: &mut Ui, key: &'static str, overlay: &Overlay<'_>, up: bool, pad: f32, mut f: impl FnMut(&mut Ui)) -> pxui::OverlayResponse {
    kit::popup(ui, key, &overlay.stroke(ink(TEXT)), up, |ui| { ui.column(Node::column().w(Size::Grow).pad(pad - 1.0), |ui| f(ui)); })
}

/// Where a popover "w" wide over "anchor" starts: it ends with the anchor, or starts with it where the window has no room.
pub(crate) fn over(ui: &Ui, anchor: pxui::Rect, w: f32) -> f32 {
    let end = anchor.x + anchor.w - w;
    if end >= 5.0 { end } else { anchor.x.min(ui.content_rect().w - w - 5.0).max(5.0) }
}

/// How tall "rows" are as a menu.
pub(crate) fn menu_height<A: Copy>(rows: &[Row<'_, A>]) -> f32 { (rows.iter().map(Row::height).sum::<f32>() + 4.0).min(448.0) }

/// A menu with headings that ends at "at.y"; "along" of its width lies left of "at.x". An attached menu belongs to the popover under it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn menu<A: Copy>(ui: &mut Ui, key: &'static str, name: &str, at: Point, along: f32, min_w: f32, attached: bool, rows: &[Row<'_, A>], lit: &mut Option<usize>) -> Picked<A> {
    menu_rows(ui, key, name, at, along, min_w, attached, &|emit| rows.iter().copied().for_each(emit), lit).0
}

/// The same menu for rows generated on demand, such as a model catalog.
#[allow(clippy::too_many_arguments)]
pub(crate) fn menu_rows<'a, A: Copy + 'a>(ui: &mut Ui, key: &'static str, name: &str, at: Point, along: f32, min_w: f32, attached: bool, rows: &impl Fn(&mut dyn FnMut(Row<'a, A>)), lit: &mut Option<usize>) -> (Picked<A>, f32) {
    let (w, height, count) = menu_metrics(ui, rows, min_w);
    let h = height.min(at.y - S[3]);
    let mut picked = Picked::Nothing;
    let down = ui.key_pressed(KeyCode::ArrowDown, Mods::NONE);
    if count > 0 && (down || ui.key_pressed(KeyCode::ArrowUp, Mods::NONE)) {
        let start = if down { lit.map_or(0, |i| i + 1) } else { lit.unwrap_or(0) + count - 1 } % count;
        let mut i = 0;
        let mut nearest = count;
        let mut next = None;
        rows(&mut |row| {
            if row.action().is_some() {
                let distance = if down { (i + count - start) % count } else { (start + count - i) % count };
                if distance < nearest { (nearest, next) = (distance, Some(i)); }
            }
            i += 1;
        });
        if next.is_some() { *lit = next; }
    }
    let activate = lit.filter(|_| ui.key_pressed(KeyCode::Enter, Mods::NONE));
    let at = Point::new((at.x - w * along).min(ui.content_rect().w - w - S[3]).max(S[3]), at.y - h);
    let overlay = Overlay::DEFAULT.name(name).at(at).w_px(w).h_px(h).max_h_px(h);
    let overlay = if attached { overlay.attached() } else { overlay };
    let popup = popover(ui, key, &overlay, true, S[0], |ui| {
        let mut index = 0;
        rows(&mut |row| {
            let i = index;
            index += 1;
            if activate == Some(i) {
                if let Some(action) = row.action() { picked = Picked::Row(action); }
            }
            match &row {
                Row::Head { text, pad, weight } => { ui.id(i as u64, |ui| { ui.row(kit::FIT.h_px(row.height()).padding(*pad), |ui| { ui.label(text, META.weight(*weight)); }); }); }
                Row::Gap(h) => { ui.id(i as u64, |ui| { ui.node("gap", Node::DEFAULT.h_px(*h)); }); }
                Row::Item { text, note, keys, checked, danger, off, action } => {
                    let press = menu_row(ui, i, *lit == Some(i), *danger, *off, |ui, color| {
                        let quiet = if color == TEXT { TEXT2 } else { color };
                        if let Some(checked) = checked {
                            ui.row(kit::FIT.w_px(15.0), |ui| { if *checked { ui.label("✓", BODY.color(color)); } });
                        }
                        ui.row(kit::FIT.gap(3.0), |ui| {
                            let text = ui.label(text, BODY.color(color).ellipsis());
                            if *off { super::fade(ui, &text, color, 0.4); }
                            if !note.is_empty() { ui.label(note, BODY.color(quiet).ellipsis()); }
                        });
                        if !keys.is_empty() {
                            ui.row(Node::row().w(Size::Grow).justify(Justify::End), |ui| { ui.label(keys, META.color(quiet)); });
                        }
                    });
                    ui.a11y_name(&press.handle, &app_core::text::Text::joined(" · ", [*text, *note]));
                    let mut states = if *off { pxui::A11yStates::NONE } else { pxui::A11yStates::ENABLED };
                    if let Some(checked) = checked {
                        states = states.with(pxui::A11yStates::CHECKABLE);
                        if *checked { states = states.with(pxui::A11yStates::CHECKED); }
                    }
                    ui.set_role(&press.handle, Role::MenuItem, states);
                    if ui.signal(&press.handle).hovered { *lit = Some(i); }
                    if press.clicked && !off { picked = Picked::Row(*action); }
                }
                Row::More { text, open, action } => {
                    let press = menu_row(ui, i, *lit == Some(i) || *open, false, false, |ui, color| {
                        ui.label(text, BODY.color(color).grow().ellipsis().pad(22.0));
                        let icon = ui.node("chevron", Node::DEFAULT.w_px(14.0).h_px(14.0));
                        chevron(ui, &icon, color);
                    });
                    ui.a11y_name(&press.handle, text);
                    ui.set_role(&press.handle, Role::MenuItem, pxui::A11yStates::NONE);
                    if press.clicked || (!open && ui.signal(&press.handle).hovered) { picked = Picked::Row(*action); }
                }
            }
        });
    });
    (if popup.open { picked } else { Picked::Closed }, w)
}

fn menu_row(ui: &mut Ui, key: usize, lit: bool, danger: bool, off: bool, mut f: impl FnMut(&mut Ui, ColorToken)) -> Response {
    let ground = if danger { kit::DANGER } else { TEXT };
    let look = if lit && !off { Look::NONE.fill(ink(ground)) } else { Look::NONE };
    let looks = States::of(look).disabled(look);
    ui.pressable(key as u64, Node::row().w(Size::Grow).h_px(*CTL).pad_x(S[4]).gap(S[1]).align(pxui::ui::Align::Center), &Pressable::DEFAULT.look(&looks).disabled(off), |ui, _| {
        f(ui, if lit && !off { kit::BG } else { ground });
    })
}

pub(crate) fn chevron(ui: &mut Ui, icon: &pxui::Handle, color: ColorToken) {
    ui.canvas(icon, move |paint, rect| {
        let (x, y) = (rect.x + 5.25, rect.y + 3.5);
        let stroke = Stroke::new(ink(color)).width(1.2);
        paint.line((x, y), (x + 3.5, y + 3.5), stroke);
        paint.line((x + 3.5, y + 3.5), (x, y + 7.0), stroke);
    });
}
