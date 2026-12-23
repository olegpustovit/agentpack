//! Linecast, Galley's motion (ui/DESIGN.md "Motion"): what appears arrives once, along the reading direction, and then holds still.
//! Every move is the painter's: a view's table entry changes and nothing is laid out or painted again.
use pxui::theme::Curve;
use pxui::ui::{Handle, Key, Keyframe, Node, Target};
use pxui::{Keyframes, Point, Repeat, Ui};
use std::cell::Cell;

/// The four lengths, in seconds.
pub const DUR: [f32; 4] = [0.12, 0.2, 0.32, 0.46];
/// Between one part of a page and the next, and between two rows of a list.
const STAGGER: f32 = 0.036;
const ROW_STAGGER: f32 = 0.024;
/// What was already there this long after a page is shown is shown, not arriving.
const SETTLE: f64 = 1.5;

const EASE: Curve = Curve::Bezier { duration: 0.0, points: [0.1, 0.9, 0.2, 1.0] };
/// The web's --spring at the 16 of its 25 samples that shape it.
const SPRING: Curve = Curve::Table {
    duration: 0.0,
    count: 16,
    positions: [0.0, 0.041667, 0.083333, 0.125, 0.166667, 0.208333, 0.25, 0.291667, 0.333333, 0.375, 0.416667, 0.5, 0.583333, 0.666667, 0.791667, 1.0],
    values: [0.0, 0.082, 0.256, 0.448, 0.621, 0.76, 0.861, 0.931, 0.974, 0.999, 1.011, 1.015, 1.01, 1.004, 1.001, 1.0],
};

/// How a part arrives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Move {
    /// A headline or a line that appears, typeset from the left.
    Set,
    /// What stands under a headline advances like paper; a request's card takes longer.
    Feed,
    /// A transcript shown.
    Fresh,
    Card,
    /// A new message.
    Lift,
    /// A menu over its word.
    Over,
    /// A menu under its word.
    Drop,
    Fade,
    /// A reply's next block: it never travels, so the reader's line holds.
    Block,
    /// A chosen word, or a step's next label.
    Fill,
    /// A limit's bar.
    Meter,
    /// A chart's column.
    Rise,
    /// Details opened by hand.
    Unfold,
    Sheet,
    /// A list's row, from the left.
    Row,
    /// A phone's page, from the right.
    Push,
}

struct Shape {
    by: (f32, f32),
    cut: [f32; 4],
    fade: bool,
    seconds: f32,
    curve: Curve,
}

impl Move {
    const fn shape(self) -> Shape {
        const NONE: [f32; 4] = [0.0; 4];
        let (by, cut, fade, seconds, curve) = match self {
            Move::Set => ((-16.0, 0.0), [0.0, 0.0, 1.0, 0.0], true, DUR[2], EASE),
            Move::Feed => ((0.0, 8.0), NONE, true, DUR[2], SPRING),
            Move::Fresh => ((0.0, 8.0), NONE, true, DUR[2], EASE),
            Move::Card => ((0.0, 8.0), NONE, true, DUR[3], SPRING),
            Move::Lift => ((0.0, 4.0), NONE, true, DUR[2], SPRING),
            Move::Over => ((0.0, 4.0), NONE, true, DUR[1], SPRING),
            Move::Drop => ((0.0, -4.0), NONE, true, DUR[1], SPRING),
            Move::Fade => ((0.0, 0.0), NONE, true, DUR[1], EASE),
            Move::Block => ((0.0, 0.0), NONE, true, DUR[2], EASE),
            Move::Fill => ((0.0, 0.0), [0.0, 0.0, 1.0, 0.0], false, DUR[2], EASE),
            Move::Meter => ((0.0, 0.0), [0.0, 0.0, 1.0, 0.0], false, DUR[3], EASE),
            Move::Rise => ((0.0, 0.0), [0.0, 1.0, 0.0, 0.0], false, DUR[2], EASE),
            Move::Unfold => ((0.0, 0.0), [0.0, 0.0, 0.0, 1.0], true, DUR[2], EASE),
            Move::Sheet => ((0.0, 16.0), NONE, true, DUR[2], SPRING),
            Move::Row => ((-16.0, 0.0), NONE, true, DUR[2], SPRING),
            Move::Push => ((24.0, 0.0), NONE, true, DUR[2], SPRING),
        };
        Shape { by, cut, fade, seconds, curve }
    }
}

thread_local! {
    /// The page shown: what it is, and since when.
    static PAGE: Cell<(u64, f64)> = const { Cell::new((0, 0.0)) };
    /// Set while a phone's page is pushed in: the push carries all it holds.
    static CARRIED: Cell<bool> = const { Cell::new(false) };
    /// Where the composer starts, which a sent message rises from.
    static FLOOR: Cell<f32> = const { Cell::new(0.0) };
    static BUILT: Cell<u64> = const { Cell::new(0) };
    static PLACE: Cell<usize> = const { Cell::new(0) };
    /// Tests look at a page at rest; those of motion turn it on.
    static ON: Cell<bool> = const { Cell::new(!cfg!(test)) };
}

/// Says which page is shown; a different one arrives anew.
pub fn page(ui: &Ui, shown: u64) {
    PAGE.with(|page| if page.get().0 != shown { page.set((shown, ui.now())); });
}

/// Whether what opens now moves.
pub fn moving(ui: &Ui) -> bool { !still(ui) }

/// A page's groups count their places from here.
pub fn first() { PLACE.set(0); }

/// A page's next group, which feeds in after the one before it.
pub fn next<K: Into<Key>>(ui: &mut Ui, key: K, f: impl FnMut(&mut Ui)) -> Handle {
    let place = PLACE.get() + 1;
    PLACE.set(place);
    part(ui, key, place, Move::Feed, f)
}

#[cfg(test)]
pub(crate) fn test_on(on: bool) { ON.set(on); }

fn still(ui: &Ui) -> bool { !ON.get() || ui.tokens().reduced_motion }

/// Whether the page has been there long enough that what appears now is news.
pub fn news(ui: &Ui) -> bool { ui.now() - PAGE.get().1 > SETTLE }

/// `f` in a view of its own, so that it can move as one piece. It is built whenever what holds it is.
pub fn group<K: Into<Key>>(ui: &mut Ui, key: K, f: impl FnMut(&mut Ui)) -> Handle {
    // Never the same twice, so that it is never kept for what it showed before.
    BUILT.set(BUILT.get().wrapping_add(1));
    ui.view_of(key, &BUILT.get(), f)
}

/// `f`, arriving once as `how`, `delay` seconds in.
pub fn arrive<K: Into<Key>>(ui: &mut Ui, key: K, how: Move, delay: f32, f: impl FnMut(&mut Ui)) -> Handle {
    let view = group(ui, key, f);
    once(ui, &view, 1, how, delay);
    view
}

/// `f`, the page's `place`th part: it arrives after those before it, once for every page shown.
pub fn part<K: Into<Key>>(ui: &mut Ui, key: K, place: usize, how: Move, f: impl FnMut(&mut Ui)) -> Handle {
    let view = group(ui, key, f);
    once(ui, &view, PAGE.get().0 as i64 | 1, how, place.min(5) as f32 * STAGGER);
    view
}

/// Moves `view` in as `how` unless it already arrived for `stamp` (never 0).
pub fn once(ui: &mut Ui, view: &Handle, stamp: i64, how: Move, delay: f32) {
    if ui.state(view, 0) == stamp { return; }
    ui.set_state(view, stamp);
    if !CARRIED.get() { play(ui, view, how, delay); }
}

/// `f`, arriving as `how` if it is `news`; else it was there before, and holds still.
pub fn live<K: Into<Key>>(ui: &mut Ui, key: K, how: Move, news: bool, f: impl FnMut(&mut Ui)) -> Handle {
    let view = group(ui, key, f);
    if news { once(ui, &view, 1, how, 0.0); } else if ui.state(&view, 0) == 0 { ui.set_state(&view, 1); }
    view
}

/// A phone's page: one opened `over` its list is pushed in from the right with all it holds.
pub fn pushed(ui: &mut Ui, over: bool, f: impl FnMut(&mut Ui)) {
    CARRIED.set(true);
    let view = group(ui, "pushed", f);
    CARRIED.set(false);
    let stamp = PAGE.get().0 as i64 | 1;
    if over { once(ui, &view, stamp, Move::Push, 0.0); } else { ui.set_state(&view, stamp); }
}

/// Says where the composer starts.
pub fn floor(y: f32) { FLOOR.set(y); }

/// A message sent: it rises from the composer to its place, once.
pub fn sent(ui: &mut Ui, f: impl FnMut(&mut Ui)) {
    let view = group(ui, "sent", f);
    match ui.state(&view, 0) {
        // Its place is known a frame after it is laid out.
        0 => {
            ui.set_state(&view, 1);
            if still(ui) { return; }
            ui.animate(&view, Target::Opacity(0.0), Curve::Steps { duration: 0.0, count: 1 });
            ui.request_frame();
        }
        1 => {
            ui.set_state(&view, 2);
            if still(ui) { return; }
            let up = (FLOOR.get() - ui.rect(&view).y).max(0.0);
            let curve = if up > 120.0 { EASE } else { SPRING };
            ui.animate_keys(&view, &[Keyframe::offset(0.0, 0.0, up), Keyframe::opacity(DUR[1], 1.0).curve(EASE), Keyframe::offset(DUR[3], 0.0, 0.0).curve(curve)], &Keyframes::DEFAULT);
        }
        _ => {}
    }
}

/// Slides `view`, now `top` from its list's top, from where it was; whether it was there before.
pub fn slide(ui: &mut Ui, view: &Handle, top: f32) -> bool {
    let (was, at) = (ui.state(view, 0), i64::from(top.to_bits()) | 1 << 32);
    if was == at { return true; }
    ui.set_state(view, at);
    if was != 0 { fly(ui, view, (0.0, f32::from_bits(was as u32) - top), DUR[2], true); }
    was != 0
}

/// Moves `node` in as `how`. A cut needs a view; an ordinary node moves its own paint alone.
pub fn play(ui: &mut Ui, node: &Handle, how: Move, delay: f32) {
    if still(ui) { return; }
    let shape = how.shape();
    let end = delay + shape.seconds;
    // Unseen until its turn: the first stop is reached from here.
    let instant = Curve::Steps { duration: 0.0, count: 1 };
    if shape.fade { ui.animate(node, Target::Opacity(0.0), instant); }
    let mut keys = [Keyframe::opacity(0.0, 1.0); 6];
    let mut n = 0;
    let mut stop = |key: Keyframe| { keys[n] = key; n += 1; };
    if shape.cut != [0.0; 4] { stop(Keyframe::reveal(delay, shape.cut).curve(instant)); }
    if shape.by != (0.0, 0.0) { stop(Keyframe::offset(delay, shape.by.0, shape.by.1).curve(instant)); }
    if shape.fade { stop(Keyframe::opacity(delay, 0.0).curve(instant)); }
    if shape.cut != [0.0; 4] { stop(Keyframe::reveal(end, [0.0; 4]).curve(shape.curve)); }
    if shape.by != (0.0, 0.0) { stop(Keyframe::offset(end, 0.0, 0.0).curve(shape.curve)); }
    if shape.fade { stop(Keyframe::opacity(end, 1.0).curve(shape.curve)); }
    if !shape.fade && delay > 0.0 { ui.animate(node, Target::Reveal(shape.cut), instant); }
    ui.animate_keys(node, &keys[..n], &Keyframes::DEFAULT);
}

/// The cuts that carry the strip from `from` to `to`, in widths of its line about the sweep's middle, along the line in `seconds`:
/// the middle runs from half a width before the line to half a width past it.
fn strip(from: f32, to: f32, seconds: f32) -> [(f32, [f32; 4]); 6] {
    let mut stops = [-0.5, -to, -from, 1.0 - to, 1.0 - from, 1.5].map(|middle: f32| middle.clamp(-0.5, 1.5));
    stops.sort_by(f32::total_cmp);
    stops.map(|middle| ((middle + 0.5) / 2.0 * seconds, [(middle + from).clamp(0.0, 1.0), 0.0, (1.0 - middle - to).clamp(0.0, 1.0), 0.0]))
}

/// A line of work under way, wrapped at `width`: ink runs through it for as long as it is shown. The painter moves it; nothing is built again.
pub fn sweep(ui: &mut Ui, text: &str, style: pxui::Label, width: f32) {
    let style = style.wrap();
    let size = ui.text_service().measure(text, style, Some(width)).unwrap_or_default();
    let style = style.w_px(size.width.ceil());
    if still(ui) { ui.label(text, style); return; }
    ui.stack(Node::stack().w_px(size.width.ceil()).h_px(size.height), |ui| {
        let label = ui.label(text, style);
        // The strips below show it in its place.
        crate::chat::fade(ui, &label, crate::kit::TEXT2, 0.0);
        let (rest, lit) = (ui.color(crate::kit::TEXT2), ui.color(crate::kit::TEXT));
        // The web's gradient in steps: strips side by side, each in its own ink, so that no letter is drawn over another.
        for (i, (from, to, ink)) in [(-9.0, -0.45, 0.0), (-0.45, -0.27, 0.2), (-0.27, -0.09, 0.6), (-0.09, 0.09, 1.0), (0.09, 0.27, 0.6), (0.27, 0.45, 0.2), (0.45, 9.0, 0.0)].into_iter().enumerate() {
            let ink = rest.blend(lit, ink);
            let strip_view = ui.view_of(i as u64, &(pxui::ui::key_of(0, text), ui.tokens().dark, size.width.to_bits()), |ui| {
                let node = ui.node("ink", Node::DEFAULT.w_px(size.width.ceil()).h_px(size.height));
                let text = app_core::text::Text::from(text);
                ui.canvas(&node, move |paint, rect| { let _ = paint.text_spans(Point::new(rect.x, rect.y), style, rect.w, &text, &[pxui::TextSpan::new(0, text.len() as u32).color(ink)]); });
            });
            let linear = Curve::Bezier { duration: 0.0, points: [0.0, 0.0, 1.0, 1.0] };
            ui.animate_keys(&strip_view, &strip(from, to, 1.8).map(|(time, cut)| Keyframe::reveal(time, cut).curve(linear)), &Keyframes::DEFAULT.repeat(Repeat::Forever));
        }
    });
}

/// Carries `view`, now `by` away from where it was, from there to its place.
pub fn fly(ui: &mut Ui, view: &Handle, by: (f32, f32), seconds: f32, spring: bool) {
    if still(ui) || by == (0.0, 0.0) { return; }
    let curve = if spring { SPRING } else { EASE };
    ui.animate(view, Target::Opacity(1.0), Curve::Steps { duration: 0.0, count: 1 });
    ui.animate_keys(view, &[Keyframe::offset(0.0, by.0, by.1), Keyframe::offset(seconds, 0.0, 0.0).curve(curve)], &Keyframes::DEFAULT);
}

/// The rows of a list: all arrive with it from the left, a new one when it comes, and one that moved slides to its place.
/// A row that only scrolls back into sight holds still.
#[derive(Default)]
pub struct Rows {
    /// Each row's key, its place, and when it came.
    known: Vec<(u64, f32, f64)>,
    spare: Vec<(u64, f32, f64)>,
    shown: u64,
}

impl Rows {
    /// The rows there are now, each with its place from the list's top. `shown` names the list; another one arrives anew.
    pub fn sync(&mut self, now: f64, shown: u64, rows: impl Iterator<Item = (u64, f32)>) {
        if self.shown != shown { self.known.clear(); self.shown = shown; }
        self.spare.clear();
        for (key, top) in rows {
            let came = self.known.iter().find(|row| row.0 == key).map_or(now, |row| row.2);
            self.spare.push((key, top, came));
        }
        std::mem::swap(&mut self.known, &mut self.spare);
    }

    /// Moves the row `key`, `place`th of those in sight, whose view is `view`.
    pub fn draw(&self, ui: &mut Ui, view: &Handle, key: u64, place: usize) {
        let Some(&(_, top, came)) = self.known.iter().find(|row| row.0 == key) else { return };
        if !slide(ui, view, top) && ui.now() - came < 0.05 {
            play(ui, view, Move::Row, place.min(8) as f32 * ROW_STAGGER);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::ui::{Node, Size};
    use pxui::{FrameIn, Role, testing};

    #[test]
    fn a_part_arrives_once_and_again_on_another_page() {
        ON.set(true);
        let mut ui = pxui::doc::frames(1, &mut |_| {});
        let mut at = |ui: &mut Ui, time: f64, shown: u64| {
            ui.frame(&FrameIn::new(300.0, 200.0).time(time), &mut |ui| {
                page(ui, shown);
                part(ui, "part", 1, Move::Feed, |ui| {
                    let node = ui.node("box", Node::DEFAULT.w(Size::Grow).h_px(20.0).role(Role::Button));
                    ui.a11y_name(&node, "Box");
                });
            }).unwrap();
            testing::find(ui, Role::Button, "Box").map(|rect| rect.y)
        };
        let rest = at(&mut ui, 9.0, 1);
        let start = at(&mut ui, 9.04, 1).unwrap();
        let end = at(&mut ui, 10.0, 1).unwrap();
        assert!(start > end + 4.0, "it starts under its place: {rest:?} {start} {end}");
        assert_eq!(at(&mut ui, 10.1, 1), Some(end));
        at(&mut ui, 10.2, 2);
        assert!(at(&mut ui, 10.25, 2).unwrap() > end + 4.0, "another page arrives anew");
        ON.set(false);
    }

    #[test]
    fn neighbouring_strips_cover_a_line_without_a_gap_or_an_overlap() {
        let edges = [-9.0, -0.45, -0.09, 0.45, 9.0];
        let at = |cuts: [(f32, [f32; 4]); 6], time: f32| {
            let i = cuts.windows(2).position(|pair| time <= pair[1].0).unwrap();
            let ((from, a), (to, b)) = (cuts[i], cuts[i + 1]);
            let part = if to > from { (time - from) / (to - from) } else { 1.0 };
            [0, 2].map(|side| a[side] + (b[side] - a[side]) * part)
        };
        for time in (0..=36).map(|step| (step as f32 * 0.05).min(1.8)) {
            let mut covered = 0.0;
            for pair in edges.windows(2) {
                let [left, right] = at(strip(pair[0], pair[1], 1.8), time);
                if left + right < 1.0 { assert!((left - covered).abs() < 1e-4, "{time}: {left} after {covered}"); covered = 1.0 - right; }
            }
            assert!((covered - 1.0).abs() < 1e-4, "{time}: {covered}");
        }
    }

    #[test]
    fn a_long_step_wraps_in_its_width() {
        let mut ui = pxui::doc::frames(1, &mut |_| {});
        let step = "Running the whole test suite in the workspace";
        for on in [true, false] {
            ON.set(on);
            for time in [1.0, 1.05] {
                ui.frame(&FrameIn::new(300.0, 200.0).time(time), &mut |ui| { ui.column(Node::column(), |ui| sweep(ui, step, pxui::Label::BODY, 120.0)); }).unwrap();
            }
            let at = testing::find(&ui, Role::Label, step).unwrap();
            assert!(at.w <= 120.0 && at.h > 30.0, "moving {on}: {at:?}");
        }
        ON.set(false);
    }

    #[test]
    fn a_new_row_arrives_and_a_moved_one_slides() {
        ON.set(true);
        let mut ui = pxui::doc::frames(1, &mut |_| {});
        let mut rows = Rows::default();
        let mut at = |ui: &mut Ui, time: f64, keys: &[u64]| {
            rows.sync(time, 1, keys.iter().enumerate().map(|(i, key)| (*key, i as f32 * 20.0)));
            ui.frame(&FrameIn::new(300.0, 200.0).time(time), &mut |ui| {
                ui.column(Node::column().w(Size::Grow), |ui| for (i, &key) in keys.iter().enumerate() {
                    let view = group(ui, key, |ui| {
                        let node = ui.node("box", Node::DEFAULT.w(Size::Grow).h_px(20.0).role(Role::Button));
                        ui.a11y_name(&node, if key == 7 { "Seven" } else { "Other" });
                    });
                    rows.draw(ui, &view, key, i);
                });
            }).unwrap();
            testing::find(ui, Role::Button, "Seven").map(|rect| (rect.x, rect.y))
        };
        at(&mut ui, 1.0, &[7]);
        let (x, y) = at(&mut ui, 2.0, &[7]).unwrap();
        at(&mut ui, 3.0, &[8, 7]);
        let (_, sliding) = at(&mut ui, 3.05, &[8, 7]).unwrap();
        assert!(sliding > y && sliding < y + 20.0, "{sliding} between {y} and {}", y + 20.0);
        assert_eq!(at(&mut ui, 4.0, &[8, 7]), Some((x, y + 20.0)));
        ON.set(false);
    }
}
