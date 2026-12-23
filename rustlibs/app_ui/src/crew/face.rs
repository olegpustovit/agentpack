//! The web's crew characters (web `features/crew/squish.js` and `crew.css`): a seed draws the same shape here as there.
//! A face is rastered in device pixels, because its body is a blurred union of circles under a threshold, and painted as runs.
use app_core::readers::crew::Traits;
use pxui::geom::{Rect, Rgba};
use pxui::theme::ColorToken;
use pxui::ui::Node;
use pxui::{Fill, Handle, Key, Ui};
use std::cell::RefCell;
use std::hash::{Hash, Hasher};
use std::f64::consts::{PI, TAU};

/// What a face acts out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mood {
    #[default]
    Idle,
    Thinking,
    Searching,
    Found,
    Needs,
    Failed,
    Stopped,
}

impl Mood {
    /// A progress step's mood: a result pops, thinking and writing knead, any tool step looks around.
    pub fn of_step(step: &str) -> Self {
        let starts = |words: &[&str]| words.iter().any(|word| step.get(..word.len()).is_some_and(|head| head.eq_ignore_ascii_case(word)));
        let ends = |words: &[&str]| words.iter().any(|word| step.get(..word.len()).is_some_and(|head| head.eq_ignore_ascii_case(word))
            && !step[word.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
        if step.is_empty() || starts(&["think", "writ", "draft", "plan"]) {
            Self::Thinking
        } else if ends(&["found", "got", "done", "finished"]) {
            Self::Found
        } else {
            Self::Searching
        }
    }
}

// mulberry32, as the lab writes it.
struct Dice(u32);

impl Dice {
    fn new(seed: i64) -> Self { Self(seed as u32) }
    fn roll(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6D2B_79F5);
        let a = self.0;
        let mut t = (a ^ (a >> 15)).wrapping_mul(1 | a);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
    fn range(&mut self, a: f64, b: f64) -> f64 { ((a + (b - a) * self.roll()) * 1000.0).round() / 1000.0 }
    fn chance(&mut self, p: f64) -> bool { self.roll() < p }
    fn pick(&mut self, count: usize) -> usize { (self.roll() * count as f64) as usize }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ears { None, Round, Cat }
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mouth { Smile, Cat, O, Wavy, Blep, Smirk, None }
#[derive(Clone, Copy, Debug, PartialEq)]
enum Orbit { Orbit, Drift, Rise }

/// A character's drawing parameters: a seed's roll with an agent's own traits laid over it.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    seed: i64,
    key: u64,
    /// An agent CLI's own colour in place of the hue's.
    tint: Option<ColorToken>,
    base: Option<[f64; 3]>,
    hue: f64, size: f64, squash: f64, lobes: f64, lobe_size: f64, lobe_spread: f64, lumpy: f64, peak: f64,
    ears: Ears, arms: bool, legs: bool, antenna: bool, sats: f64, sat_mode: Orbit,
    float: f64, speed: f64, chaos: f64, merge: f64, spin: f64,
    eye_size: f64, eye_gap: f64, eye_y: f64, lid: f64, gaze: f64, blink: f64,
    mouth: Mouth, mouth_size: f64, tilt: f64, eye_tilt: f64, mouth_shift: f64, blush: f64, muzzle: bool,
}

impl Default for Look {
    fn default() -> Self { Self::new(0, &Traits::new()) }
}

/// The name a seed suggests for a new agent.
pub fn suggested_name(seed: i64) -> String { roll(seed).0 }

fn roll(seed: i64) -> (String, Look) {
    const SYLLABLES: [&str; 20] = ["bo", "mi", "pu", "lu", "ko", "ni", "pi", "mo", "zu", "fu", "ta", "ri", "ba", "gu", "wo", "pe", "chi", "nu", "po", "ki"];
    let mut r = Dice::new(seed);
    let lobes = if r.chance(0.4) { r.pick(7) as f64 + 2.0 } else { 0.0 };
    let (a, b) = (SYLLABLES[r.pick(20)], SYLLABLES[r.pick(20)]);
    let mut name = if r.chance(0.3) { format!("{a}{a}") } else if r.chance(0.8) { format!("{a}{b}") } else { format!("{a}{b}n") };
    name[..1].make_ascii_uppercase();
    let hue = (r.roll() * 360.0).floor();
    let size = r.range(0.85, 1.05);
    let squash = if r.chance(0.5) { r.range(-0.15, 0.3) } else { 0.0 };
    let (lobe_size, lobe_spread, lumpy) = (r.range(0.28, 0.5), r.range(0.7, 0.95), r.range(0.0, 0.7));
    let peak = if r.chance(0.18) { r.range(0.4, 1.0) } else { 0.0 };
    let ears = [Ears::None, Ears::None, Ears::None, Ears::Round, Ears::Cat][r.pick(5)];
    let (arms, legs, antenna) = (r.chance(0.25), r.chance(0.25), r.chance(0.25));
    let sats = if r.chance(0.3) { r.pick(3) as f64 + 1.0 } else { 0.0 };
    let sat_mode = [Orbit::Orbit, Orbit::Drift, Orbit::Rise][r.pick(3)];
    let _accent = r.chance(0.4);
    let (float, speed, chaos, merge) = (r.range(0.1, 0.8), r.range(0.6, 1.4), r.range(0.0, 0.7), r.range(0.4, 0.95));
    let spin = if lobes > 0.0 && r.chance(0.4) { r.range(0.2, 0.8) } else { 0.0 };
    let (eye_size, eye_gap, eye_y) = (r.range(0.13, 0.19), r.range(0.36, 0.56), r.range(0.04, 0.26));
    let lid = if r.chance(0.2) { r.range(0.25, 0.5) } else { 0.0 };
    let (gaze, blink) = (r.range(0.0, 0.7), r.range(0.3, 0.9));
    let mouth = [Mouth::Smile, Mouth::Smile, Mouth::Cat, Mouth::Cat, Mouth::O, Mouth::Wavy, Mouth::Blep, Mouth::Smirk][r.pick(8)];
    let mouth_size = r.range(0.8, 1.2);
    let (tilt, eye_tilt, mouth_shift) = (r.range(-9.0, 9.0), r.range(-0.06, 0.06), r.range(-0.2, 0.2));
    let blush = r.range(0.3, 0.8);
    let _top = r.pick(5);
    let muzzle = r.chance(0.15);
    (name, Look {
        seed, key: 0, tint: None, base: None, hue, size, squash, lobes, lobe_size, lobe_spread, lumpy, peak, ears, arms, legs, antenna, sats, sat_mode,
        float, speed, chaos, merge, spin, eye_size, eye_gap, eye_y, lid, gaze, blink, mouth, mouth_size, tilt, eye_tilt, mouth_shift, blush, muzzle,
    })
}

impl Look {
    /// The character of an agent CLI (web "MASCOTS").
    pub fn mascot(harness: &str) -> &'static Self {
        static LOOKS: [std::sync::OnceLock<Look>; 7] = [const { std::sync::OnceLock::new() }; 7];
        let (at, seed, traits) = match harness {
            "codex" => (0, 33, r#"{"hue":268,"lobes":0,"peak":1,"lid":0.45,"mouth":"smirk","tilt":-4,"lumpy":0.1,"ears":"none","arms":false,"legs":false,"antenna":false,"sats":0,"squash":-0.1,"muzzle":false,"mouthShift":0.12}"#),
            "agent" | "cursor" => (1, 21, r#"{"lid":0,"hue":162,"lobes":0,"arms":true,"antenna":true,"legs":false,"ears":"none","peak":0,"sats":0,"mouth":"wavy","eyeGap":0.36,"eyeSize":0.19,"tilt":8,"float":0.6,"muzzle":false,"squash":0.05}"#),
            "grok" => (2, 42, r#"{"lid":0,"hue":112,"lobes":0,"sats":4,"satMode":"rise","mouth":"blep","eyeSize":0.17,"tilt":6,"chaos":0.6,"ears":"none","peak":0,"arms":false,"legs":false,"antenna":false,"squash":0.12,"muzzle":false}"#),
            "opencode" => (3, 56, r#"{"lid":0,"hue":300,"lobes":0,"legs":true,"squash":0.25,"mouth":"o","eyeGap":0.58,"eyeSize":0.13,"ears":"none","peak":0,"arms":false,"antenna":false,"sats":0,"muzzle":false}"#),
            "omp" => (4, 18, "{}"),
            "agy" => (5, 27, "{}"),
            _ => (6, 4, "{}"),
        };
        LOOKS[at].get_or_init(|| {
            let mut look = Self::new(seed, &app_core::readers::crew::traits(traits));
            let color = crate::theme::harness_color(if harness == "agent" { "cursor" } else { harness });
            (look.tint, look.key) = (Some(color), look.key ^ (u64::from(color.0) + 1));
            look
        })
    }

    /// Tells looks apart.
    pub(super) fn key(&self) -> u64 { self.key }

    /// How much of `preset` this character has, from 0 to 1.
    pub(super) fn likeness(&self, preset: &Traits) -> f64 {
        let score = preset.iter().map(|(key, value)| {
            let number = match key.as_str() {
                "squash" => self.squash, "lobes" => self.lobes, "lobeSize" => self.lobe_size, "lobeSpread" => self.lobe_spread, "peak" => self.peak,
                "sats" => self.sats, "spin" => self.spin, "eyeSize" => self.eye_size, "eyeGap" => self.eye_gap, "lid" => self.lid, _ => 0.0,
            };
            let same = match key.as_str() {
                "ears" => self.ears == if value.as_str() == Some("round") { Ears::Round } else { Ears::None },
                "satMode" => self.sat_mode == Orbit::Orbit,
                "muzzle" => value.as_bool() == Some(self.muzzle),
                "arms" => value.as_bool() == Some(self.arms),
                "legs" => value.as_bool() == Some(self.legs),
                "antenna" => value.as_bool() == Some(self.antenna),
                _ => return 1.0 - (number - value.as_f64().unwrap_or(0.0)).abs().min(1.0),
            };
            f64::from(u8::from(same))
        });
        score.sum::<f64>() / preset.len().max(1) as f64
    }

    /// The mouth's place among smile, cat, o, wavy, blep and smirk.
    pub(super) fn mouth_index(&self) -> usize {
        [Mouth::Smile, Mouth::Cat, Mouth::O, Mouth::Wavy, Mouth::Blep, Mouth::Smirk].iter().position(|mouth| *mouth == self.mouth).unwrap_or(0)
    }

    pub fn new(seed: i64, traits: &Traits) -> Self {
        let mut p = roll(seed).1;
        let mut hash = std::hash::DefaultHasher::new();
        (seed, traits).hash(&mut hash);
        p.key = hash.finish();
        let number = |key: &str, rolled: f64, low: f64, high: f64| {
            traits.get(key).map_or(rolled, |value| value.as_f64().unwrap_or(0.0)).clamp(low, high)
        };
        let word = |key: &str| traits.get(key).map(|value| value.as_str().unwrap_or_default());
        let flag = |key: &str, rolled: bool| traits.get(key).map_or(rolled, |value| value.as_bool().unwrap_or(false));
        p.hue = number("hue", p.hue, 0.0, 360.0);
        p.size = number("size", p.size, 0.75, 1.12);
        p.squash = number("squash", p.squash, -0.3, 0.35);
        p.lobes = number("lobes", p.lobes, 0.0, 8.0);
        p.lobe_size = number("lobeSize", p.lobe_size, 0.2, 0.6);
        p.lobe_spread = number("lobeSpread", p.lobe_spread, 0.6, 1.1);
        p.lumpy = number("lumpy", p.lumpy, 0.0, 1.0);
        p.peak = number("peak", p.peak, 0.0, 1.0);
        p.sats = number("sats", p.sats, 0.0, 4.0);
        p.float = number("float", p.float, 0.0, 1.0);
        p.speed = number("speed", p.speed, 0.3, 2.0);
        p.chaos = number("chaos", p.chaos, 0.0, 1.0);
        p.merge = number("merge", p.merge, 0.0, 1.0);
        p.spin = number("spin", p.spin, 0.0, 1.0);
        p.eye_size = number("eyeSize", p.eye_size, 0.1, 0.22);
        p.eye_gap = number("eyeGap", p.eye_gap, 0.3, 0.65).max(p.eye_size * 1.7);
        p.eye_y = number("eyeY", p.eye_y, -0.05, 0.35);
        p.lid = number("lid", p.lid, 0.0, 0.6);
        p.gaze = number("gaze", p.gaze, 0.0, 1.0);
        p.blink = number("blink", p.blink, 0.0, 1.0);
        p.mouth_size = number("mouthSize", p.mouth_size, 0.6, 1.4);
        p.tilt = number("tilt", p.tilt, -12.0, 12.0);
        p.eye_tilt = number("eyeTilt", p.eye_tilt, -0.12, 0.12);
        p.mouth_shift = number("mouthShift", p.mouth_shift, -0.35, 0.35);
        p.blush = number("blush", p.blush, 0.0, 1.0);
        p.ears = word("ears").map_or(p.ears, |name| match name { "round" => Ears::Round, "cat" => Ears::Cat, _ => Ears::None });
        p.sat_mode = word("satMode").map_or(p.sat_mode, |name| match name { "drift" => Orbit::Drift, "rise" => Orbit::Rise, _ => Orbit::Orbit });
        p.mouth = word("mouth").map_or(p.mouth, |name| match name {
            "cat" => Mouth::Cat, "o" => Mouth::O, "wavy" => Mouth::Wavy, "blep" => Mouth::Blep, "smirk" => Mouth::Smirk, "none" => Mouth::None,
            _ => Mouth::Smile,
        });
        p.arms = flag("arms", p.arms);
        p.legs = flag("legs", p.legs);
        p.antenna = flag("antenna", p.antenna) && p.peak <= 0.3;
        p.muzzle = flag("muzzle", p.muzzle);
        if p.muzzle {
            p.eye_y = p.eye_y.min(0.16);
            if p.mouth == Mouth::None { p.mouth = Mouth::Smile; }
        }
        p
    }
}

// How long an idle face's blink cycle lasts, and where in it the lids move.
fn blink_period(look: &Look) -> f64 { ((2.4 + (1.0 - look.blink) * 7.0) * 10.0).round() / 10.0 }

/// Draws the character `look`, `size` square. Up to 52 px an idle one only blinks, up to 32 px it holds still.
pub fn face<K: Into<Key>>(ui: &mut Ui, key: K, look: &Look, name: &str, size: f32, mood: Mood) -> Handle {
    let still = ui.tokens().reduced_motion;
    let node = ui.node(key, Node::DEFAULT.w_px(size).h_px(size).shrink(0.0).role(if name.is_empty() { pxui::Role::Unknown } else { pxui::Role::Image }));
    if !name.is_empty() { ui.a11y_name(&node, name); }
    // The slot remembers when this mood began: needs, found, failed and stopped play once and hold.
    let now = ui.now();
    let kept = ui.state(&node, 0);
    let began = f64::from(f32::from_bits((kept >> 8) as u32));
    let began = if kept & 0xff == mood as i64 + 1 { began } else {
        ui.set_state(&node, i64::from((now as f32).to_bits()) << 8 | (mood as i64 + 1));
        now
    };
    let mut time = None;
    if !still {
        match mood {
            Mood::Idle if size <= 32.0 => {}
            Mood::Idle if size <= 52.0 => {
                let period = blink_period(look);
                let at = now.rem_euclid(period);
                if at >= period * 0.92 {
                    time = Some(at);
                    ui.repaint_after(1.0 / 60.0);
                } else {
                    ui.repaint_after(period * 0.92 - at + 0.001);
                }
            }
            // An ambient loop reads the same at 30 frames a second.
            Mood::Idle | Mood::Thinking | Mood::Searching => {
                time = Some(now);
                ui.repaint_after(1.0 / 30.0);
            }
            _ if now - began < 5.0 => {
                time = Some(now - began);
                ui.repaint_after(1.0 / 60.0);
            }
            _ => {}
        }
    }
    let tint = look.tint.map(|token| ui.color(token));
    let mut look = *look;
    look.base = tint.map(|c| [c.r, c.g, c.b].map(|part| f64::from(part) / 255.0));
    let input = ((look.key, mood, time.map(f64::to_bits), size.to_bits(), tint.map(|c| [c.r, c.g, c.b])),);
    ui.within(&node, &mut |ui| {
        ui.view_of("face", &input, |ui| {
            let art = ui.node("art", Node::DEFAULT.w_px(size).h_px(size));
            ui.canvas(&art, move |paint, rect| {
                let density = paint.density();
                raster(&look, mood, time, size, density, &mut |x, y, w, color| {
                    let unit = 1.0 / density;
                    paint.fill(Rect::new(rect.x + x as f32 * unit, rect.y + y as f32 * unit, w as f32 * unit, unit), Fill::new(color));
                });
            });
        });
    });
    node
}

// ---- pose ----

fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let at = |a: f64, b: f64, t: f64| 3.0 * a * t * (1.0 - t) * (1.0 - t) + 3.0 * b * t * t * (1.0 - t) + t * t * t;
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        if at(x1, x2, middle) < x { low = middle; } else { high = middle; }
    }
    at(y1, y2, (low + high) / 2.0)
}
fn ease(x: f64) -> f64 { bezier(0.25, 0.1, 0.25, 1.0, x) }
fn ease_in_out(x: f64) -> f64 { bezier(0.42, 0.0, 0.58, 1.0, x) }
fn ease_out(x: f64) -> f64 { bezier(0.0, 0.0, 0.58, 1.0, x) }

// A CSS keyframe track at `phase` 0..1; each segment is eased on its own, as CSS does.
fn track<const N: usize>(keys: &[(f64, [f64; N])], phase: f64, curve: fn(f64) -> f64) -> [f64; N] {
    let next = keys.iter().position(|(at, _)| *at > phase).unwrap_or(keys.len() - 1).max(1);
    let ((from, a), (to, b)) = (keys[next - 1], keys[next]);
    let t = curve(((phase - from) / (to - from)).clamp(0.0, 1.0));
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

// An alternating loop's place between -1 and 1.
fn sway(time: f64, period: f64, delay: f64) -> f64 {
    let turn = ((time - delay) / period).max(0.0).rem_euclid(2.0);
    ease_in_out(if turn > 1.0 { 2.0 - turn } else { turn }) * 2.0 - 1.0
}

#[derive(Clone, Copy)]
struct Affine([f64; 6]);

impl Affine {
    const UNIT: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    fn times(self, o: Self) -> Self {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (self.0, o.0);
        Self([a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f])
    }
    fn moved(self, x: f64, y: f64) -> Self { self.times(Self([1.0, 0.0, 0.0, 1.0, x, y])) }
    fn scaled(self, x: f64, y: f64) -> Self { self.times(Self([x, 0.0, 0.0, y, 0.0, 0.0])) }
    fn turned(self, degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        self.times(Self([cos, sin, -sin, cos, 0.0, 0.0]))
    }
    fn point(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }
    fn size(&self) -> f64 { (self.0[0] * self.0[3] - self.0[1] * self.0[2]).abs().sqrt() }
    fn inverse(&self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        Self([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det])
    }
}

struct Pose {
    aim: [f64; 2],
    // Of the whole body about its feet: x and y scale, turn, x and y offset.
    body: [f64; 5],
    eyes: [f64; 2],
    eye_x: f64,
    gaze: f64,
    chew: f64,
    // Seconds for the floating parts, or one-shot settled.
    float: Option<f64>,
    settled: bool,
}

fn pose(look: &Look, mood: Mood, time: Option<f64>, size: f32) -> Pose {
    const REST: [f64; 5] = [1.0, 1.0, 0.0, 0.0, 0.0];
    const LOW: [f64; 5] = [1.12, 0.86, 0.0, 0.0, 0.0];
    let mut pose = Pose { aim: [0.0; 2], body: REST, eyes: [1.0; 2], eye_x: 0.0, gaze: 0.0, chew: 1.0, float: None, settled: true };
    let once = |t: f64, length: f64| (t / length).min(1.0);
    match mood {
        Mood::Idle => {
            pose.settled = false;
            let Some(t) = time else { return pose };
            let period = blink_period(look);
            const LIDS: [(f64, [f64; 1]); 4] = [(0.0, [1.0]), (0.92, [1.0]), (0.95, [0.1]), (1.0, [1.0])];
            pose.eyes = [0.0, 0.07].map(|delay| track(&LIDS, (t - delay).max(0.0).rem_euclid(period) / period, ease)[0]);
            if size > 52.0 {
                pose.float = Some(t);
                pose.gaze = t;
                pose.body = track(&[(0.0, REST), (0.5, [1.035, 0.965, 0.0, 0.0, 0.0]), (1.0, REST)], (t / 2.8).fract(), ease_in_out);
                pose.aim = track(&[
                    (0.0, [0.0, 0.0]), (0.12, [0.0, 0.0]), (0.22, [0.75, -0.15]), (0.40, [0.75, -0.15]), (0.50, [-0.65, 0.25]),
                    (0.62, [-0.65, 0.25]), (0.72, [0.1, -0.35]), (0.88, [0.1, -0.35]), (1.0, [0.0, 0.0]),
                ], (t / 8.0).fract(), ease_in_out);
            }
        }
        Mood::Thinking => {
            pose.settled = false;
            let Some(t) = time else { return pose };
            pose.float = Some(t);
            pose.body = track(&[(0.0, REST), (0.5, [1.07, 0.93, 0.0, 0.0, 0.0]), (1.0, REST)], (t / 0.55).fract(), ease_in_out);
            pose.aim = [0.35 * sway(t, 1.3, 0.0), 0.5];
            pose.eye_x = track(&[(0.0, [-1.0]), (0.5, [1.2]), (1.0, [-1.0])], (t / 1.4).fract(), ease_in_out)[0];
            pose.chew = 0.7 - 0.3 * sway(t, 0.3, 0.0);
        }
        Mood::Searching => {
            pose.settled = false;
            let Some(t) = time else {
                pose.aim = [0.8, 0.0];
                return pose;
            };
            let (left, up, right) = ([1.0, 1.0, -7.0, -1.985, 0.244], [1.0, 1.0, 0.0, 0.0, -3.0], [1.0, 1.0, 7.0, 1.985, 0.244]);
            pose.float = Some(t);
            pose.body = track(&[(0.0, left), (0.25, up), (0.5, right), (0.75, up), (1.0, left)], (t / 1.2).fract(), ease_in_out);
            pose.aim = track(&[(0.0, [-0.9, 0.0]), (0.5, [0.9, 0.0]), (1.0, [-0.9, 0.0])], (t / 1.2).fract(), ease_in_out);
            pose.chew = 0.7 - 0.3 * sway(t, 0.3, 0.0);
        }
        Mood::Needs => {
            pose.aim = [0.0, -0.2];
            if let Some(t) = time {
                pose.float = Some(t);
                pose.body = track(&[
                    (0.0, REST), (0.15, LOW), (0.4, [0.92, 1.1, 0.0, 0.0, -12.0]), (0.62, [1.08, 0.92, 0.0, 0.0, 0.0]),
                    (0.78, [0.98, 1.02, 0.0, 0.0, 0.0]), (1.0, REST),
                ], once(t, 1.0), |x| bezier(0.3, 0.7, 0.4, 1.0, x));
            }
        }
        Mood::Found => if let Some(t) = time {
            pose.float = Some(t);
            pose.body = track(&[
                (0.0, REST), (0.18, [1.28, 0.74, 0.0, 0.0, 0.0]), (0.38, [0.84, 1.18, 0.0, 0.0, -7.08]), (0.56, [1.1, 0.92, 0.0, 0.0, 0.0]),
                (0.74, [0.96, 1.04, 0.0, 0.0, 0.0]), (1.0, REST),
            ], once(t, 0.8), ease_out);
            if t < 1.6 { pose.aim = [0.45 * sway(t, 1.6, 0.0), -0.1]; }
        },
        Mood::Failed | Mood::Stopped => {
            pose.body = LOW;
            if let Some(t) = time {
                pose.float = Some(t);
                if t < 4.0 { pose.aim = [0.0, 0.45 + 0.15 * (sway(t, 4.0, 0.0) + 1.0)]; }
                let shift = |x: f64| [1.12, 0.86, 0.0, x * 1.12, 0.0];
                pose.body = if mood == Mood::Failed {
                    track(&[(0.0, LOW), (0.2, shift(-3.0)), (0.4, shift(3.0)), (0.6, shift(-2.0)), (0.8, shift(1.0)), (1.0, LOW)], once(t, 0.42), ease_out)
                } else {
                    track(&[(0.0, LOW), (0.5, [1.16, 0.82, 0.0, 0.0, 0.0]), (1.0, LOW)], once(t, 4.0), ease_in_out)
                };
            }
        }
    }
    pose
}

// ---- shapes ----

struct Ball { x: f64, y: f64, r: f64, dx: f64, dy: f64, d: f64, delay: f64 }

fn ball(r: &mut Dice, p: &Look, radius: f64, x: f64, y: f64, rad: f64, k: f64, way: Option<(f64, f64)>) -> Ball {
    let a = way.map_or_else(|| y.atan2(x), |(dx, dy)| dy.atan2(dx)) + (r.roll() - 0.5) * TAU * p.chaos;
    let amp = p.float * radius * 0.1 * k * (1.0 + p.chaos * r.roll());
    let d = (1.8 + r.roll() * 1.6 * p.chaos) / p.speed;
    Ball { x, y, r: rad, dx: amp * a.cos(), dy: amp * a.sin(), d, delay: -r.roll() * d }
}

#[derive(Clone, Copy)]
enum Shape { Ellipse(f64, f64, f64, f64), Rect(f64, f64, f64, f64), Line(usize, usize, f64), Area(usize, usize) }

#[derive(Default)]
struct Scratch { mask: Vec<f32>, spare: Vec<f32>, color: Vec<[f32; 4]>, points: Vec<(f64, f64)> }

thread_local!(static SCRATCH: RefCell<Scratch> = RefCell::default());

struct Canvas<'a> { w: usize, h: usize, color: &'a mut [[f32; 4]], points: &'a mut Vec<(f64, f64)> }

impl Canvas<'_> {
    fn curve(&mut self, from: (f64, f64), control: (f64, f64), to: (f64, f64)) {
        if self.points.last() != Some(&from) { self.points.push(from); }
        for step in 1..=10 {
            let (t, u) = (f64::from(step) / 10.0, 1.0 - f64::from(step) / 10.0);
            let at = |a: f64, b: f64, c: f64| u * u * a + 2.0 * u * t * b + t * t * c;
            self.points.push((at(from.0, control.0, to.0), at(from.1, control.1, to.1)));
        }
    }

    // Paints `shape` of the `at` space in `ink`, one pixel of coverage at its edge.
    fn paint(&mut self, at: Affine, shape: Shape, ink: [f64; 3], alpha: f64) {
        let mut box_ = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut cover = |x: f64, y: f64| {
            let (x, y) = at.point(x, y);
            box_ = [box_[0].min(x), box_[1].min(y), box_[2].max(x), box_[3].max(y)];
        };
        match shape {
            Shape::Ellipse(x, y, rx, ry) => for (dx, dy) in [(-rx, -ry), (rx, -ry), (-rx, ry), (rx, ry)] { cover(x + dx, y + dy); },
            Shape::Rect(x, y, w, h) => for (dx, dy) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)] { cover(x + dx, y + dy); },
            Shape::Line(a, b, w) => for &(x, y) in &self.points[a..b] { cover(x - w, y - w); cover(x + w, y + w); cover(x - w, y + w); cover(x + w, y - w); },
            Shape::Area(a, b) => for &(x, y) in &self.points[a..b] { cover(x, y); },
        }
        let (scale, back) = (at.size(), at.inverse());
        let clip = |value: f64, end: usize| value.clamp(0.0, end as f64) as usize;
        for row in clip(box_[1].floor() - 1.0, self.h)..clip(box_[3].ceil() + 1.0, self.h) {
            for column in clip(box_[0].floor() - 1.0, self.w)..clip(box_[2].ceil() + 1.0, self.w) {
                let (x, y) = back.point(column as f64 + 0.5, row as f64 + 0.5);
                let distance = match shape {
                    Shape::Ellipse(cx, cy, rx, ry) => {
                        let (x, y) = (x - cx, y - cy);
                        let (k, slope) = ((x / rx).hypot(y / ry), (x / (rx * rx)).hypot(y / (ry * ry)));
                        if slope == 0.0 { -rx.min(ry) } else { k * (k - 1.0) / slope }
                    }
                    Shape::Rect(left, top, w, h) => (left - x).max(x - left - w).max(top - y).max(y - top - h),
                    Shape::Line(a, b, w) => segments(&self.points[a..b]).map(|(p, q)| to_segment((x, y), p, q)).fold(f64::MAX, f64::min) - w / 2.0,
                    Shape::Area(a, b) => {
                        let points = &self.points[a..b];
                        let close = (points[points.len() - 1], points[0]);
                        let mut inside = false;
                        let mut near = f64::MAX;
                        for (p, q) in segments(points).chain([close]) {
                            near = near.min(to_segment((x, y), p, q));
                            if (p.1 > y) != (q.1 > y) && x < (q.0 - p.0) * (y - p.1) / (q.1 - p.1) + p.0 { inside = !inside; }
                        }
                        if inside { -near } else { near }
                    }
                };
                let cover = ((0.5 - distance * scale).clamp(0.0, 1.0) * alpha) as f32;
                if cover > 0.0 {
                    let pixel = &mut self.color[row * self.w + column];
                    for (channel, ink) in pixel[..3].iter_mut().zip(ink) { *channel += (ink as f32 - *channel) * cover; }
                    // Outside the body the shape stands alone.
                    if pixel[3] == 0.0 { for (channel, ink) in pixel[..3].iter_mut().zip(ink) { *channel = ink as f32; } }
                    pixel[3] += (1.0 - pixel[3]) * cover;
                }
            }
        }
    }
}

fn segments(points: &[(f64, f64)]) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ { points.windows(2).map(|pair| (pair[0], pair[1])) }

fn to_segment(at: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 { 0.0 } else { (((at.0 - a.0) * dx + (at.1 - a.1) * dy) / length).clamp(0.0, 1.0) };
    (at.0 - a.0 - dx * t).hypot(at.1 - a.1 - dy * t)
}

fn oklch(l: f64, c: f64, h: f64) -> [f64; 3] {
    let (b, a) = h.to_radians().sin_cos();
    let (a, b) = (c * a, c * b);
    let cube = |value: f64| value * value * value;
    let (l, m, s) = (
        cube(l + 0.396_337_777_4 * a + 0.215_803_757_3 * b),
        cube(l - 0.105_561_345_8 * a - 0.063_854_172_8 * b),
        cube(l - 0.089_484_177_5 * a - 1.291_485_548 * b),
    );
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
    ].map(|value| {
        let value = value.clamp(0.0, 1.0);
        if value <= 0.003_130_8 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
    })
}

const fn hex(value: u32) -> [f64; 3] { [(value >> 16) as f64 / 255.0, (value >> 8 & 255) as f64 / 255.0, (value & 255) as f64 / 255.0] }
const EYE: [f64; 3] = hex(0x2a_2133);
const BLUSH: [f64; 3] = hex(0xff_5f8a);
const TONGUE: [f64; 3] = hex(0xff_7f97);

// Paints the character through `run`(x, y, width, color) in device pixels from the box's corner; a hop may leave the box.
fn raster(p: &Look, mood: Mood, time: Option<f64>, size: f32, density: f32, run: &mut dyn FnMut(i32, i32, i32, Rgba)) {
    let pose = pose(p, mood, time, size);
    let (idle, working) = (mood == Mood::Idle, matches!(mood, Mood::Thinking | Mood::Searching));
    let down = matches!(mood, Mood::Failed | Mood::Stopped);
    let speed = match mood { Mood::Idle => 1.0, Mood::Thinking | Mood::Searching => 0.4, Mood::Needs => 0.55, Mood::Found => 0.75, _ => 2.4 };

    // The body: every ball in the order the lab rolls it.
    let mut r = Dice::new(p.seed.wrapping_mul(7919).wrapping_add(13));
    let big = 24.0 * p.size;
    let mut balls = [const { None::<Ball> }; 40];
    let mut used = 0;
    let mut add = |ball: Ball| { balls[used] = Some(ball); used += 1; };
    let sq = p.squash;
    add(ball(&mut r, p, big, 0.0, 0.0, big * (1.0 - sq.abs() * 0.4), 0.4, None));
    if sq > 0.04 {
        for side in [-1.0, 1.0] { add(ball(&mut r, p, big, side * big * sq * 1.1, big * sq * 0.3, big * (1.0 - sq * 0.5), 0.6, None)); }
    }
    if sq < -0.04 { add(ball(&mut r, p, big, 0.0, big * sq * 1.2, big * (1.0 + sq * 0.6), 0.6, None)); }
    let start = r.roll() * TAU;
    let lobes = p.lobes as usize;
    let mut lob = [const { None::<Ball> }; 8];
    for (i, slot) in lob.iter_mut().enumerate().take(lobes) {
        let a = start + i as f64 * TAU / p.lobes + (r.roll() - 0.5) * p.lumpy * 0.5;
        let far = big * p.lobe_spread;
        let rad = big * p.lobe_size * (1.0 + (r.roll() - 0.5) * p.lumpy * 0.5);
        *slot = Some(ball(&mut r, p, big, a.cos() * far, a.sin() * far, rad, 1.0, None));
    }
    for _ in 0..(p.lumpy * 4.0 + 0.5).floor() as usize {
        let a = r.roll() * TAU;
        let far = big * (0.62 + r.roll() * 0.22);
        let rad = big * (0.24 + r.roll() * 0.16);
        add(ball(&mut r, p, big, a.cos() * far, a.sin() * far, rad, 0.8, None));
    }
    for (i, (rad, up)) in [(0.55, 0.75), (0.36, 1.13), (0.2, 1.5)].into_iter().enumerate() {
        let i = i as f64;
        if p.peak > i * 0.33 + 0.01 { add(ball(&mut r, p, big, big * 0.1 * i * p.peak, -big * up, big * rad, 1.0 + i * 0.6, Some((0.0, -1.0)))); }
    }
    let ears: &[(f64, f64, f64, f64)] = match p.ears {
        Ears::None => &[],
        Ears::Round => &[(-0.72, -0.75, 0.33, 0.3), (0.72, -0.75, 0.33, 0.3)],
        Ears::Cat => &[(-0.6, -0.8, 0.25, 0.3), (0.6, -0.8, 0.25, 0.3), (-0.7, -1.03, 0.14, 0.5), (0.7, -1.03, 0.14, 0.5)],
    };
    for &(x, y, rad, k) in ears { add(ball(&mut r, p, big, big * x, big * y, big * rad, k, None)); }
    if p.arms { for side in [-1.0, 1.0] { add(ball(&mut r, p, big, side * big * 1.12, big * 0.12, big * 0.3, 2.2, Some((side, 0.0)))); } }
    if p.legs {
        let left = ball(&mut r, p, big, -big * 0.45, big * 1.18, big * 0.28, 1.2, Some((0.0, 1.0)));
        let mut right = ball(&mut r, p, big, big * 0.45, big * 1.18, big * 0.28, 1.2, Some((0.0, 1.0)));
        (right.delay, right.d) = (left.delay - left.d, left.d);
        add(left);
        add(right);
    }
    if p.antenna { add(ball(&mut r, p, big, 0.0, -big * 1.32, big * 0.25, 2.0, Some((0.0, -1.0)))); }

    // The body stands on the ground inside the frame.
    let mut frame = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for b in balls.iter().chain(&lob).flatten() {
        frame = [frame[0].min(b.x - b.r), frame[1].min(b.y - b.r), frame[2].max(b.x + b.r), frame[3].max(b.y + b.r)];
    }
    // Where each ball is now.
    let drift = |b: &Ball| match pose.float {
        Some(t) if !pose.settled || t < b.d * speed + b.delay => {
            let k = sway(t, b.d * speed, b.delay);
            (b.x + b.dx * k, b.y + b.dy * k, b.r)
        }
        Some(_) => (b.x + b.dx, b.y + b.dy, b.r),
        None if pose.settled => (b.x + b.dx, b.y + b.dy, b.r),
        None => (b.x, b.y, b.r),
    };
    let mut discs = [(0.0, 0.0, 0.0); 52];
    let mut count = 0;
    for b in balls.iter().flatten() { discs[count] = drift(b); count += 1; }
    if lobes > 0 {
        // The lobes turn about the middle of their own box.
        let mut own = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for b in lob.iter().flatten() { own = [own[0].min(b.x - b.r), own[1].min(b.y - b.r), own[2].max(b.x + b.r), own[3].max(b.y + b.r)]; }
        let (cx, cy) = ((own[0] + own[2]) / 2.0, (own[1] + own[3]) / 2.0);
        let turn = pose.float.filter(|_| p.spin > 0.01 && !pose.settled).map_or(0.0, |t| t / (16.0 / (p.spin * 2.0 + 0.2) / p.speed * speed) * 360.0);
        let spun = Affine::UNIT.moved(cx, cy).turned(turn).moved(-cx, -cy);
        for b in lob.iter().flatten() {
            let (x, y, rad) = drift(b);
            let (x, y) = spun.point(x, y);
            discs[count] = (x, y, rad);
            count += 1;
        }
    }
    for _ in 0..p.sats as usize {
        let rad = big * (0.18 + r.roll() * 0.1);
        let d = (3.0 + r.roll() * 2.5) / p.speed;
        discs[count] = match p.sat_mode {
            Orbit::Orbit => {
                let ax = big * (1.3 + r.roll() * 0.35);
                let ay = big * (0.22 + r.roll() * 0.2);
                let delay = -r.roll() * d;
                let y = (r.roll() - 0.5) * big * 0.3;
                frame[0] = frame[0].min(-ax - rad);
                frame[2] = frame[2].max(ax + rad);
                let (kx, ky) = match pose.float {
                    Some(t) if !pose.settled => (sway(t, d * speed, delay), sway(t, d * speed, delay - d / 2.0)),
                    _ if pose.settled => (1.0, 1.0),
                    _ => (0.0, 0.0),
                };
                (ax * kx, y + ay * ky, rad)
            }
            Orbit::Rise => {
                let x = (r.roll() - 0.5) * big * 0.6;
                let (y, rise) = (-big * 0.45, -big * (1.6 + r.roll() * 0.5));
                let dx = (r.roll() - 0.5) * big * 0.6;
                let d = d * 0.7;
                let delay = -r.roll() * d;
                match pose.float {
                    Some(t) if !pose.settled => {
                        let [mx, my, k] = track(&[(0.0, [0.0, 0.0, 0.5]), (0.25, [0.0, rise * 0.15, 1.0]), (1.0, [dx, rise, 0.15])],
                            ((t - delay) / (d * speed)).fract(), |x| bezier(0.4, 0.0, 0.7, 1.0, x));
                        (x + mx, y + my, rad * k)
                    }
                    _ if pose.settled => (x + dx, y + rise, rad * 0.15),
                    _ => (x, y, rad),
                }
            }
            Orbit::Drift => {
                let a = -PI / 2.0 + (r.roll() - 0.5) * PI * 1.4;
                let mut b = ball(&mut r, p, big, a.cos() * big * 1.15, a.sin() * big * 1.15, rad, 0.0, None);
                (b.dx, b.dy, b.d) = (a.cos() * big * 0.45, a.sin() * big * 0.45, d);
                b.delay = -r.roll() * d;
                drift(&b)
            }
        };
        count += 1;
    }

    // The frame, the turn of the head and the body's own move, as the stylesheet nests them.
    let fit = 1.15f64.min(70.0 / (frame[3] - frame[1])).min(80.0 / (frame[2] - frame[0]));
    let (tx, ty) = (50.0 - (frame[0] + frame[2]) / 2.0 * fit, 88.0 - frame[3] * fit);
    let unit = f64::from(size * density) / 86.0;
    let margin = (f64::from(size * density) * 0.22).ceil();
    let side = (f64::from(size * density).ceil() + 2.0 * margin) as usize;
    let [lx, ly] = pose.aim;
    let [sx, sy, turn, mx, my] = pose.body;
    let skew = Affine([1.0, 0.0, (-6.0 * lx).to_radians().tan(), 1.0, 0.0, 0.0]).times(Affine([1.0, (2.0 * lx).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]));
    let body = Affine::UNIT.moved(margin, margin).scaled(unit, unit).moved(-7.0, -11.0)
        .moved(50.0 + 2.0 * lx, 90.0).times(skew).moved(mx, my).turned(turn).scaled(sx, sy).moved(-50.0, -90.0)
        .moved(tx, ty).scaled(fit, fit);
    let lit = body.moved(-1.6 * lx, -1.4 * ly);
    let base = p.base.unwrap_or_else(|| oklch(((0.66 + 0.19 * ((p.hue - 95.0).to_radians().cos()).max(0.0)) * 1000.0).round() / 1000.0, 0.24, p.hue));

    SCRATCH.with_borrow_mut(|scratch| {
        let Scratch { mask, spare, color, points } = scratch;
        points.clear();
        mask.clear();
        mask.resize(side * side, 0.0);
        // Overlapping circles composite, so the union's coverage is 1 - the product of the gaps.
        let (scale, back) = (lit.size(), lit.inverse());
        for &(cx, cy, rad) in &discs[..count] {
            let (x, y) = lit.point(cx, cy);
            let reach = rad * scale * 1.35 + 2.0;
            let clip = |value: f64| value.clamp(0.0, side as f64) as usize;
            for row in clip(y - reach)..clip(y + reach) {
                for column in clip(x - reach)..clip(x + reach) {
                    let (px, py) = back.point(column as f64 + 0.5, row as f64 + 0.5);
                    let cover = (0.5 - ((px - cx).hypot(py - cy) - rad) * scale).clamp(0.0, 1.0) as f32;
                    let at = &mut mask[row * side + column];
                    *at += (1.0 - *at) * cover;
                }
            }
        }
        blur(mask, spare, side, (2.0 + p.merge * 2.6) * scale);
        color.clear();
        color.extend(mask.iter().map(|&alpha| [base[0] as f32, base[1] as f32, base[2] as f32, (alpha * 24.0 - 10.0).clamp(0.0, 1.0)]));

        let mut c = Canvas { w: side, h: side, color, points };
        features(&mut c, p, mood, &pose, body.moved(5.0 * lx, 4.0 * ly).turned(p.tilt), big, base, size <= 32.0, idle, working);

        // Runs of one color; edges are mostly single pixels.
        let edge = margin as i32;
        for row in 0..side {
            let line = &c.color[row * side..(row + 1) * side];
            let ink = |pixel: &[f32; 4]| {
                let mut rgb = [pixel[0], pixel[1], pixel[2]];
                if down {
                    let gray = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                    rgb = [(gray - 0.5) * 0.85 + 0.5; 3];
                }
                let byte = |value: f32| (value * 255.0 + 0.5) as u8;
                (byte(rgb[0]), byte(rgb[1]), byte(rgb[2]), byte(pixel[3]))
            };
            let mut from = 0;
            while from < side {
                let (red, green, blue, alpha) = ink(&line[from]);
                let mut to = from + 1;
                if alpha == 0 {
                    while to < side && line[to][3] < 0.002 { to += 1; }
                } else {
                    while to < side && ink(&line[to]) == (red, green, blue, alpha) { to += 1; }
                    run(from as i32 - edge, row as i32 - edge, (to - from) as i32, Rgba::rgba(red, green, blue, alpha));
                }
                from = to;
            }
        }
    });
}

fn blur(mask: &mut Vec<f32>, spare: &mut Vec<f32>, side: usize, sigma: f64) {
    let reach = ((sigma * 3.0).ceil() as usize).min(47);
    let mut kernel = [0.0f32; 48];
    for (i, weight) in kernel.iter_mut().enumerate().take(reach + 1) { *weight = (-((i * i) as f64) / (2.0 * sigma * sigma)).exp() as f32; }
    let total = kernel[0] + 2.0 * kernel[1..=reach].iter().sum::<f32>();
    for weight in &mut kernel { *weight /= total; }
    spare.clear();
    spare.resize(mask.len(), 0.0);
    // Each pass writes its result turned a quarter, so both run along rows.
    for _ in 0..2 {
        for row in 0..side {
            let line = &mask[row * side..(row + 1) * side];
            if line.iter().all(|value| *value == 0.0) {
                for column in 0..side { spare[column * side + row] = 0.0; }
                continue;
            }
            for column in 0..side {
                let mut sum = line[column] * kernel[0];
                for (i, weight) in kernel.iter().enumerate().take(reach + 1).skip(1) {
                    let left = if column >= i { line[column - i] } else { 0.0 };
                    let right = line.get(column + i).copied().unwrap_or(0.0);
                    sum += (left + right) * weight;
                }
                spare[column * side + row] = sum;
            }
        }
        std::mem::swap(mask, spare);
    }
}

fn features(c: &mut Canvas<'_>, p: &Look, mood: Mood, pose: &Pose, at: Affine, big: f64, base: [f64; 3], tiny: bool, idle: bool, working: bool) {
    let mut r = Dice::new(p.seed.wrapping_add(99));
    let e0 = p.eye_size * big;
    let er = e0 * if mood == Mood::Needs { 1.22 } else if working { 0.9 } else { 1.0 };
    let gap = (p.eye_gap * big).max(e0 * 1.7);
    let (ey, slope) = (p.eye_y * big, p.eye_tilt * big);
    let (yl, yr) = (ey - slope, ey + slope);
    let (mx, my) = (p.mouth_shift * big * 0.4, ey + e0 * 1.25 + 1.2);
    let (thin, thick) = if tiny { (1.9, 1.9) } else { (1.25, 2.2) };
    if p.muzzle {
        c.paint(at, Shape::Ellipse(mx, my - 0.6, gap * 0.6, gap * 0.42), oklch(0.96, 0.04, p.hue), 1.0);
        c.paint(at, Shape::Ellipse(mx, my - 2.4, 1.6, 1.1), EYE, 1.0);
    }
    let asleep = matches!(mood, Mood::Failed | Mood::Stopped);
    if asleep || mood == Mood::Found {
        let w = er * 0.95;
        let (drop, bend) = if asleep { (0.0, w * 0.65) } else { (0.8, -w * 0.75) };
        // A small face's eyes grow about the middle of both arcs.
        let y = (yl + yr) / 2.0 + drop + (bend - drop) / 4.0;
        let grown = if tiny { at.moved(0.0, y).scaled(1.4, 1.4).moved(0.0, -y) } else { at };
        for (x, y) in [(-gap, yl), (gap, yr)] {
            let from = c.points.len();
            c.curve((x - w, y + drop), (x, y + bend), (x + w, y + drop));
            c.paint(grown, Shape::Line(from, c.points.len(), thick), EYE, 1.0);
        }
    } else {
        // The eyes wander together, or apart when the gaze is chaotic enough.
        let mut wander = || {
            if !idle || p.gaze < 0.03 { return (0.0, 0.0); }
            let d = (3.0 + r.roll() * 4.0) * (1.3 - p.gaze * 0.6);
            let delay = -r.roll() * d;
            if pose.float.is_none() { return (0.0, 0.0); }
            let [x, y] = track(&[
                (0.0, [0.0, 0.0]), (0.18, [1.0, -1.0]), (0.30, [1.0, -1.0]), (0.45, [-1.0, 0.0]), (0.55, [-1.0, 0.0]),
                (0.72, [0.4, 1.0]), (0.82, [0.4, 1.0]), (1.0, [0.0, 0.0]),
            ], ((pose.gaze - delay) / d).fract(), ease_in_out);
            (x * p.gaze * er * 0.5, y * p.gaze * er * 0.32)
        };
        let left = wander();
        let right = if p.gaze > 0.55 { wander() } else { left };
        let lid = p.lid > 0.02 && (idle || working);
        for (i, (x, y, (gx, gy))) in [(-gap, yl, left), (gap, yr, right)].into_iter().enumerate() {
            let middle = if lid { y - 0.6 } else { y };
            let (kx, ky) = if tiny { (1.4, 1.4) } else { (1.0, if p.blink > 0.02 { pose.eyes[i] } else { 1.0 }) };
            let at = at.moved(gx + if tiny { 0.0 } else { pose.eye_x }, gy).moved(x, middle).scaled(kx, ky).moved(-x, -middle);
            c.paint(at, Shape::Ellipse(x, y, er, er), EYE, 1.0);
            if lid {
                let edge = y - er + 2.0 * er * p.lid;
                c.paint(at, Shape::Rect(x - er - 1.0, y - er - 1.2, 2.0 * er + 2.0, 2.0 * er * p.lid + 1.2), base, 1.0);
                let from = c.points.len();
                c.points.extend([(x - er - 0.3, edge), (x + er + 0.3, edge)]);
                c.paint(at, Shape::Line(from, c.points.len(), thin), EYE, 1.0);
            }
        }
    }
    let blush = p.blush * match mood { Mood::Idle => 1.0, Mood::Thinking | Mood::Searching => 0.6, Mood::Needs => 0.8, Mood::Found => 1.1, _ => 0.7 };
    if blush > 0.02 {
        for (x, y) in [(-gap - er * 0.7, yl), (gap + er * 0.7, yr)] {
            c.paint(at, Shape::Ellipse(x, y + er + 2.6, e0 * 1.05, e0 * 0.6), BLUSH, (blush.min(1.0) * 100.0).round() / 100.0);
        }
    }
    let at = at.moved(mx, my).scaled(p.mouth_size, p.mouth_size);
    let from = c.points.len();
    match mood {
        Mood::Needs => c.paint(at, Shape::Ellipse(0.0, 1.6, 1.7, 2.1), EYE, 1.0),
        Mood::Thinking | Mood::Searching => c.paint(at, Shape::Ellipse(0.0, 0.8, 1.4, 1.4 * pose.chew), EYE, 1.0),
        Mood::Failed | Mood::Stopped => c.paint(at, Shape::Ellipse(0.0, 0.8, 1.2, 0.9), EYE, 1.0),
        Mood::Found => {
            c.curve((-3.2, 0.0), (0.0, 6.0), (3.2, 0.0));
            c.paint(at, Shape::Area(from, c.points.len()), EYE, 1.0);
            let from = c.points.len();
            c.curve((-1.6, 3.4), (0.0, 1.6), (1.6, 3.4));
            c.curve((1.6, 3.4), (0.0, 4.6), (-1.6, 3.4));
            c.paint(at, Shape::Area(from, c.points.len()), TONGUE, 1.0);
        }
        Mood::Idle => {
            match p.mouth {
                Mouth::Smile | Mouth::Blep => c.curve((-2.8, 0.0), (0.0, 3.0), (2.8, 0.0)),
                Mouth::Cat => {
                    c.curve((-3.2, 0.0), (-1.6, 2.2), (0.0, 0.0));
                    c.curve((0.0, 0.0), (1.6, 2.2), (3.2, 0.0));
                }
                Mouth::Wavy => {
                    c.curve((-3.5, 1.0), (-2.3, -0.6), (-1.15, 1.0));
                    c.curve((-1.15, 1.0), (0.05, 2.6), (1.2, 1.0));
                    c.curve((1.2, 1.0), (2.4, -0.6), (3.55, 1.0));
                }
                Mouth::Smirk => c.curve((-2.6, 0.8), (0.5, 2.8), (3.2, -1.3)),
                Mouth::O => c.paint(at, Shape::Ellipse(0.0, 1.0, 1.4, 1.8), EYE, 1.0),
                Mouth::None => {}
            }
            if c.points.len() > from { c.paint(at, Shape::Line(from, c.points.len(), thin), EYE, 1.0); }
            if p.mouth == Mouth::Blep {
                let from = c.points.len();
                c.curve((0.3, 1.2), (1.8, 5.0), (3.3, 1.2));
                c.paint(at, Shape::Area(from, c.points.len()), TONGUE, 1.0);
            }
        }
    }
}


#[cfg(test)]
#[test]
fn crew_faces_roll_the_webs_characters() {
    // From `cute(generate(seed))` of the web's squish.js.
    for (seed, name, numbers, mouth, muzzle) in [
        (7, "Kigu", [167.0, 0.898, 0.0, 2.0, 0.764, 0.109, 0.0, 0.0, 1.302, 0.479, 0.375, 0.512, 0.0, 0.388, 1.186, 2.239, 0.32], Mouth::Wavy, false),
        (12, "Riri", [4.0, 0.989, 0.0, 2.0, 0.884, 0.021, 0.0, 0.0, 0.844, 0.613, 0.0, 0.386, 0.318, 0.208, 1.043, 2.137, 0.473], Mouth::Smile, false),
        (3, "Bobo", [274.0, 0.946, -0.077, 0.0, 0.838, 0.136, 0.828, 0.0, 1.265, 0.406, 0.0, 0.422, 0.0, 0.294, 0.947, 4.009, 0.539], Mouth::Smile, false),
        (1066, "Gugu", [93.0, 0.937, 0.073, 3.0, 0.89, 0.051, 0.938, 1.0, 1.244, 0.401, 0.0, 0.439, 0.0, 0.087, 0.987, 8.247, 0.491], Mouth::Blep, false),
        (987654321, "Pubo", [135.0, 0.937, -0.033, 0.0, 0.945, 0.506, 0.0, 0.0, 0.729, 0.818, 0.0, 0.531, 0.0, 0.29, 0.911, 1.083, 0.496], Mouth::Smile, false),
    ] {
        let p = Look::new(seed, &Traits::new());
        assert_eq!(suggested_name(seed), name);
        assert_eq!([p.hue, p.size, p.squash, p.lobes, p.lobe_spread, p.lumpy, p.peak, p.sats, p.speed, p.merge, p.spin, p.eye_gap, p.lid, p.gaze,
            p.mouth_size, p.tilt, p.blush].map(|value| (value * 1000.0).round() as i64), numbers.map(|value: f64| (value * 1000.0).round() as i64), "seed {seed}");
        assert_eq!((p.mouth, p.muzzle), (mouth, muzzle));
    }
    let traits: Traits = [("peak".into(), 1.into()), ("antenna".into(), true.into()), ("eyeSize".into(), 0.19.into())].into_iter().collect();
    let p = Look::new(7, &traits);
    assert!(!p.antenna && p.peak == 1.0 && p.eye_gap >= 0.19 * 1.7);
}

#[cfg(test)]
#[test]
fn crew_faces_fill_the_same_box_at_every_size() {
    let look = Look::new(7, &Traits::new());
    for (size, density) in [(24.0, 1.0), (44.0, 1.0), (96.0, 2.0)] {
        for mood in [Mood::Idle, Mood::Searching, Mood::Needs, Mood::Found, Mood::Failed] {
            let (mut solid, mut low) = (0, 0);
            raster(&look, mood, None, size, density, &mut |_, y, w, color| {
                if color.a == 255 { solid += w; low = low.max(y); }
            });
            let side = size * density;
            assert!(solid as f32 > side * side * 0.25, "{mood:?} at {size} fills {solid}");
            assert!((low as f32 / side - 0.88).abs() < 0.06, "{mood:?} at {size} stands at {low}");
        }
    }
}
