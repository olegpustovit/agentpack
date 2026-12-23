use std::{collections::BTreeMap, sync::Arc};

use crate::kit::{self, harness_color, ink, BODY, CTL, HEAD, META, PRESS, S, TEXT, TEXT2};
use pxui::geom::{Edges, Rect};
use pxui::theme::ColorToken;
use pxui::ui::{key_of, Align, Node, Size};
use pxui::theme::Look;
use pxui::{Label, Fill, Pressable, Role, TextAlign, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Range {
    Day,
    Week,
    Month,
}

impl Range {
    pub(super) fn from_query(value: Option<&str>) -> Self {
        match value {
            Some("day" | "24h") => Self::Day,
            Some("month" | "30d") => Self::Month,
            _ => Self::Week,
        }
    }

    pub(super) fn parameter(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Day => "today",
            Self::Week => "this week",
            Self::Month => "this month",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Week => Self::Month,
            Self::Month => Self::Day,
            Self::Day => Self::Week,
        }
    }
}

/// The fixed order of the CLIs, so one keeps its place as readings change; one it does not name goes last.
pub fn cli_rank(harness: &str) -> usize {
    let harness = if harness == "agent" { "cursor" } else { harness };
    const ORDER: [&str; 7] = ["claude", "codex", "cursor", "grok", "opencode", "omp", "agy"];
    ORDER.iter().position(|id| *id == harness).unwrap_or(ORDER.len())
}

fn identity(harness: &str) -> ColorToken {
    match harness {
        "agent" => harness_color("cursor"),
        _ if cli_rank(harness) < 7 => harness_color(harness),
        _ => TEXT,
    }
}

pub struct Hour<'a> {
    pub start: i64,
    pub agent: &'a str,
    pub project: &'a str,
    pub output_tokens: u64,
    pub cost_micros: i64,
}

/// Local calendar buckets, expressed as Unix seconds. The source supplies labels and
/// boundaries together so a daylight saving transition keeps its actual duration.
/// A label is the word under the bar, or nothing, and the full name of its time.
pub struct Window<'a> {
    pub starts: &'a [i64],
    pub labels: Vec<(Box<str>, Box<str>)>,
    pub end: i64,
}

/// One CLI's bars and the text of its row: for the whole period first, then for each bucket.
struct Series {
    name: Box<str>,
    color: ColorToken,
    values: Vec<u64>,
    cells: Vec<[Box<str>; 2]>,
    cost: Box<str>,
}

#[derive(Default)]
pub struct Period {
    labels: Vec<(Box<str>, Box<str>)>,
    /// The number for the whole period, then for each bucket.
    amounts: Vec<Box<str>>,
    /// What a screen reader says about each bar.
    spoken: Vec<Box<str>>,
    /// Each bar's segments from the bottom up, as shares of the chart's height.
    bars: Vec<Arc<[(ColorToken, f32)]>>,
    cost: Box<str>,
    series: Vec<Series>,
    projects: Vec<[Box<str>; 3]>,
}

impl Period {
    /// Builds the chart and every label it can show alongside the data read, outside the UI frame.
    pub fn prepare(window: Window<'_>, hours: &[Hour<'_>], name: &dyn Fn(&str) -> &str) -> Self {
        let Some(&first) = window.starts.first() else { return Self::default() };
        let count = window.starts.len();
        let mut totals = vec![0u64; count];
        let mut series = BTreeMap::<(usize, &str), (Vec<u64>, u64)>::new();
        let mut projects = BTreeMap::<&str, u64>::new();
        for hour in hours.iter().filter(|row| row.start >= first && row.start < window.end) {
            let bucket = window.starts.partition_point(|start| *start <= hour.start) - 1;
            totals[bucket] = totals[bucket].saturating_add(hour.output_tokens);
            let (values, cost) = series.entry((cli_rank(hour.agent), hour.agent)).or_insert_with(|| (vec![0; count], 0));
            values[bucket] = values[bucket].saturating_add(hour.output_tokens);
            *cost = cost.saturating_add(hour.cost_micros.max(0) as u64);
            if !hour.project.is_empty() {
                let project = projects.entry(hour.project).or_default();
                *project = project.saturating_add(hour.output_tokens);
            }
        }
        let sum = |values: &[u64]| values.iter().copied().fold(0u64, u64::saturating_add);
        let total = sum(&totals);
        let paid = series.values().map(|(_, cost)| *cost).fold(0, u64::saturating_add);
        let most = totals.iter().copied().max().unwrap_or_default().max(1) as f32;
        let series: Vec<_> = series.into_iter().filter(|(_, (values, _))| sum(values) > 0).map(|((_, id), (values, cost))| Series {
            name: name(id).into(),
            color: identity(id),
            cells: std::iter::once((sum(&values), total)).chain(values.iter().copied().zip(totals.iter().copied()))
                .map(|(value, total)| [tokens(value).into(), share(value, total)]).collect(),
            values,
            cost: if cost > 0 { dollars(cost) } else { "".into() },
        }).collect();
        let mut projects: Vec<_> = projects.into_iter().filter(|(_, value)| *value > 0).collect();
        projects.sort_by(|a, b| b.1.cmp(&a.1));
        Self {
            amounts: std::iter::once(total).chain(totals.iter().copied())
                .map(|total| if total == 0 { "No".into() } else { tokens(total).into() }).collect(),
            spoken: totals.iter().enumerate().map(|(index, total)| {
                let mut words = vec![format!("{}: {} tokens", window.labels.get(index).map_or("", |label| &label.1), tokens(*total))];
                words.extend(series.iter().filter(|own| own.values[index] > 0).map(|own| format!("{} {}", own.name, tokens(own.values[index]))));
                words.join(" · ").into()
            }).collect(),
            bars: (0..count).map(|index| series.iter().map(|own| (own.color, own.values[index] as f32 / most)).filter(|bar| bar.1 > 0.0).collect()).collect(),
            cost: if paid > 0 { format!("{} reported", dollars(paid)).into() } else { "".into() },
            projects: projects.into_iter().take(3).map(|(id, value)| [id.into(), tokens(value).into(), share(value, total)]).collect(),
            labels: window.labels,
            series,
        }
    }
}

fn tokens(value: u64) -> String {
    match value {
        1_000_000_000.. => format!("{:.2}B", value as f64 / 1e9),
        1_000_000.. => format!("{:.1}M", value as f64 / 1e6),
        1_000.. => format!("{}K", (value + 500) / 1_000),
        _ => value.to_string(),
    }
}

fn share(value: u64, total: u64) -> Box<str> {
    if total == 0 { "".into() } else { format!("{}%", (value as f64 / total as f64 * 100.0).round()).into() }
}

fn dollars(micros: u64) -> Box<str> {
    if micros < 100_000_000 {
        return format!("${:.2}", micros as f64 / 1e6).into();
    }
    let digits = ((micros + 500_000) / 1_000_000).to_string();
    let mut text = String::from("$");
    for (index, digit) in digits.chars().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 { text.push(','); }
        text.push(digit);
    }
    text.into()
}

/// One CLI account's rate limits; no window means it is signed out.
pub struct AgentLimit {
    pub harness: Box<str>,
    pub name: Box<str>,
    /// Resets it still has to use.
    pub spare: Box<str>,
    /// How old an old reading is.
    pub age: Box<str>,
    pub windows: Vec<LimitWindow>,
}

pub struct LimitWindow {
    /// Percent left.
    pub left: f32,
    pub percent: Box<str>,
    pub label: Box<str>,
    /// When it comes back; empty when unknown.
    pub reset: Box<str>,
    pub pace: Option<Box<str>>,
}

/// The limits as they read at a moment, in Unix seconds.
pub type LimitsAt = Box<dyn Fn(i64) -> Vec<AgentLimit> + Send>;

#[derive(Default)]
pub struct UsageReport {
    /// Today, this week and this month.
    pub periods: [Period; 3],
    /// Machines whose usage is still being read.
    pub reporting: Vec<Box<str>>,
    pub offline: Option<Box<str>>,
}

#[derive(Default)]
pub struct LimitsReport {
    /// The CLIs whose shared sign-in ended: a sentence each, and how to sign in again.
    pub signed_out: Vec<(Box<str>, super::SignIn)>,
    pub limits: Option<LimitsAt>,
}

struct LimitRow {
    limit: AgentLimit,
    /// What a screen reader says for each window.
    spoken: Vec<Box<str>>,
}

#[derive(Default)]
pub(super) struct Usage {
    report: Option<Result<UsageReport, app_core::client::Error>>,
    limits_report: Option<Result<LimitsReport, app_core::client::Error>>,
    limits: Vec<LimitRow>,
    read_minute: i64,
    /// The bar under the pointer or focus, and the one a tap keeps.
    shown: Option<usize>,
    pinned: Option<usize>,
}

/// What the person asked for on the page.
pub(super) enum Request {
    Range(Range),
    SignIn(super::SignIn),
    Retry(super::UsagePart),
}

const CHART: f32 = 120.0;

fn swatch(ui: &mut Ui, color: ColorToken) {
    ui.node("swatch", Node::DEFAULT.w_px(10.0).h_px(10.0).look(Look::NONE.fill(ink(color))));
}

fn title(ui: &mut Ui, text: &str, top: f32) {
    ui.column(Node::column().padding(Edges::ZERO.t(top)), |ui| { ui.label(text, HEAD.role(Role::Heading)); });
}

fn unix_minute() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64 / 60)
}

impl Usage {
    #[cfg(feature = "fixtures")]
    pub(super) fn loaded(&self) -> bool { self.report.is_some() }

    pub(super) fn load(&mut self, report: Result<UsageReport, app_core::client::Error>) {
        self.report = Some(report);
        self.pinned = None;
    }

    pub(super) fn load_limits(&mut self, report: Result<LimitsReport, app_core::client::Error>) {
        self.limits_report = Some(report);
        self.read_minute = 0;
        self.limits.clear();
    }

    // Reset times are minute-granular.
    fn read_limits(&mut self, ui: &mut Ui) {
        let Some(limits) = self.limits_report.as_ref().and_then(|report| report.as_ref().ok()?.limits.as_ref()) else { return };
        let minute = unix_minute();
        if self.read_minute != minute {
            self.read_minute = minute;
            self.limits = limits(minute * 60).into_iter().map(|limit| LimitRow {
                spoken: limit.windows.iter().map(|window| format!("{} {}: {}, {}", limit.name, window.label, window.percent, window.reset).into()).collect(),
                limit,
            }).collect();
        }
        ui.repaint_after(60.0);
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, range: Range) -> Option<Request> {
        self.read_limits(ui);
        let mut request = None;
        if !kit::phone() { kit::headline(ui, "Usage", false); }
        if let Some(Err(error)) = &self.limits_report {
            if kit::read_failure(ui, "retry-limits", "Couldn't load limits", error) { request = Some(Request::Retry(super::UsagePart::Limits)); }
        } else if let Some(Ok(report)) = &self.limits_report {
            ui.column(Node::column().padding(Edges::ZERO.t(S[3])), |ui| {
                for (sentence, sign_in) in &report.signed_out {
                    ui.id(key_of(0, sentence), |ui| {
                        ui.row(Node::row().gap(S[4]).align(Align::Center), |ui| {
                            ui.label(sentence, *BODY);
                            if kit::word(ui, "sign-in", "Sign in").clicked { request = Some(Request::SignIn(sign_in.clone())); }
                        });
                    });
                }
            });
        }
        if !self.limits.is_empty() {
            title(ui, "Limits", S[6]);
            let list = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[3])).role(Role::List), |ui| {
                for row in &self.limits { limit(ui, row); }
            });
            ui.a11y_name(&list, "Limits");
        }
        title(ui, "Tokens", S[7]);
        let report = match &self.report {
            Some(Ok(report)) => report,
            Some(Err(error)) if error.kind == app_core::client::ErrorKind::NeedsUpdate => {
                ui.label("This gateway needs an update to show usage.", *BODY);
                return request;
            }
            Some(Err(error)) => {
                if kit::read_failure(ui, "retry-usage", "Couldn't load usage", error) { request = Some(Request::Retry(super::UsagePart::Tokens)); }
                return request;
            }
            None => { kit::working_line(ui); return request; }
        };
        let period = &report.periods[range as usize];
        let shown = self.shown.filter(|index| *index < period.bars.len());
        let index = shown.map_or(0, |index| index + 1);
        ui.row(Node::row().gap(S[3]).row_gap(if kit::phone() { S[2] } else { 0.0 }).wrap().align(Align::Baseline).padding(Edges::ZERO.t(S[3])), |ui| {
            ui.label(period.amounts.get(index).map_or("No", |text| text), { let size = if kit::phone() { 64.0 } else { 56.0 }; kit::HERO.size(size).line_height(size) });
            ui.label("output tokens", *BODY);
            if shown.is_none() {
                // A stack's baseline is its bottom, set here to the baseline of the text its button centres.
                ui.stack(kit::FIT.h_px(*CTL / 2.0 + 4.0), |ui| {
                    if kit::value(ui, "range", range.name(), BODY.weight(700), *CTL).clicked {
                        self.pinned = None;
                        request = Some(Request::Range(range.next()));
                    }
                });
            }
            let note = shown.map_or(&period.cost, |index| &period.labels[index].1);
            if !note.is_empty() { ui.label(note, *META); }
        });
        if period.bars.iter().any(|bar| !bar.is_empty()) {
            let next = chart(ui, period, shown, &mut self.pinned);
            if next != self.shown {
                self.shown = next;
                ui.request_frame();
            }
        }
        if !period.series.is_empty() {
            let list = ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[4])).role(Role::List), |ui| {
                for (key, own) in period.series.iter().enumerate() {
                    let [amount, share] = &own.cells[index];
                    ui.id(key as i64, |ui| amounts(ui, Some(own.color), &own.name, amount, share, if shown.is_none() { &own.cost } else { "" }));
                }
            });
            ui.a11y_name(&list, "CLIs");
        }
        if !period.projects.is_empty() {
            title(ui, "Top projects", S[7]);
            let list = ui.column(Node::column().w(Size::Grow).role(Role::List), |ui| {
                for (key, [name, amount, share]) in period.projects.iter().enumerate() {
                    ui.id(key as i64, |ui| amounts(ui, None, name, amount, share, ""));
                }
            });
            ui.a11y_name(&list, "Top projects");
        }
        if !report.reporting.is_empty() {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[5])), |ui| {
                for (key, name) in report.reporting.iter().enumerate() {
                    ui.id(key as i64, |ui| {
                        ui.row(Node::row().gap(S[3]).h_px(*kit::ROW_LIST).align(Align::Center), |ui| {
                            ui.label(name, *BODY);
                            kit::working_line(ui);
                        });
                    });
                }
            });
        }
        if let Some(offline) = &report.offline {
            ui.column(Node::column().w(Size::Grow).padding(Edges::ZERO.t(S[3])), |ui| { ui.label(offline, META.grow().wrap()); });
        }
        request
    }
}

/// A CLI's name over its limits: which one, how much is left, and when it comes back.
fn limit(ui: &mut Ui, row: &LimitRow) {
    let AgentLimit { harness, name, spare, age, windows } = &row.limit;
    let phone = kit::phone();
    ui.id(key_of(0, harness), |ui| {
        ui.column(Node::column().w(Size::Grow).pad_y(S[3]).gap(if phone { S[3] } else { S[1] }).role(Role::ListItem), |ui| {
            ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
                swatch(ui, identity(harness));
                ui.label(name, BODY.weight(700));
                ui.label(spare, *BODY);
                ui.label(if windows.is_empty() { "signed out" } else { age }, BODY.color(TEXT2));
            });
            for (index, (window, spoken)) in windows.iter().zip(&row.spoken).enumerate() {
                let color = if window.left <= 5.0 { kit::DANGER } else { identity(harness) };
                let label = |ui: &mut Ui, style: Label| { ui.label(&window.label, style.ellipsis()); };
                let percent = |ui: &mut Ui| {
                    let color = if window.left <= 5.0 { kit::DANGER } else if age.is_empty() { TEXT } else { TEXT2 };
                    ui.label(&window.percent, BODY.weight(700).color(color).w_px(72.0).align(if phone { TextAlign::End } else { TextAlign::Start }));
                };
                let bar = |ui: &mut Ui| {
                    let share = window.left / 100.0;
                    let bar = ui.node("bar", Node::DEFAULT.w(Size::Grow).h_px(6.0).role(Role::Progress).look(Look::NONE.fill(ink(PRESS))));
                    ui.canvas(&bar, move |paint, rect| paint.fill(Rect::new(rect.x, rect.y, rect.w * share, rect.h), Fill::new(ink(color))));
                    ui.a11y_name(&bar, spoken);
                };
                let reset = |ui: &mut Ui| {
                    ui.label(&window.reset, BODY.color(TEXT2).ellipsis());
                    if let Some(pace) = &window.pace { ui.label(pace, META.weight(700).color(TEXT)); }
                };
                let line = Node::row().w(Size::Grow).gap(S[4]).align(Align::Center);
                ui.id(index as i64, |ui| if phone {
                    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                        ui.row(line, |ui| { label(ui, BODY.grow()); percent(ui); });
                        bar(ui);
                        reset(ui);
                    });
                } else {
                    ui.row(line.min_h(24.0).padding(Edges::ZERO.l(10.0 + S[3])), |ui| {
                        label(ui, BODY.w_px(152.0));
                        percent(ui);
                        ui.column(Node::column().w_px(200.0), reset);
                        bar(ui);
                    });
                });
            }
        });
    });
}

fn amounts(ui: &mut Ui, color: Option<ColorToken>, name: &str, amount: &str, share: &str, cost: &str) {
    let (gap, [amount_w, share_w, cost_w]) = if kit::phone() { (S[2], [72.0, 48.0, 64.0]) } else { (S[4], [96.0, 64.0, 96.0]) };
    ui.row(Node::row().w(Size::Grow).min_h(*kit::ROW).gap(gap).align(Align::Center).role(Role::ListItem), |ui| {
        ui.row(Node::row().w(Size::Grow).gap(S[3]).align(Align::Center), |ui| {
            if let Some(color) = color { swatch(ui, color); }
            ui.label(name, BODY.grow().ellipsis());
        });
        ui.label(amount, BODY.align(TextAlign::End).w_px(amount_w));
        ui.label(share, META.align(TextAlign::End).w_px(share_w));
        ui.label(cost, META.align(TextAlign::End).w_px(cost_w));
    });
}

/// Stacked bars: how much, and by whom, on one scale. The number above and the rows below read the bar under the pointer.
fn chart(ui: &mut Ui, period: &Period, shown: Option<usize>, pinned: &mut Option<usize>) -> Option<usize> {
    let mut next = None;
    crate::motion::part(ui, "columns", 1, crate::motion::Move::Rise, |ui| {
    let group = ui.row(Node::row().w(Size::Grow).h_px(CHART).gap(S[1]).margin(Edges::ZERO.t(S[5])).role(Role::Group), |ui| {
        for (index, bar) in period.bars.iter().enumerate() {
            let press = kit::press(ui, index as i64, &period.spoken[index], Node::DEFAULT.w(Size::Grow).h(Size::Grow), &Pressable::DEFAULT, |_, _| ());
            if press.clicked { *pinned = if *pinned == Some(index) { None } else { Some(index) }; }
            if press.hovered || press.focused { next = Some(index); }
            let bar = Arc::clone(bar);
            let opacity = if shown.is_some_and(|shown| shown != index) { 0.35 } else { 1.0 };
            ui.canvas(&press.handle, move |paint, rect| {
                let fill = |paint: &mut pxui::Paint<'_>, y: f32, h: f32, token| {
                    let mut color = paint.color(token);
                    color.a = (f32::from(color.a) * opacity) as u8;
                    paint.fill(Rect::new(rect.x, y, rect.w, h), Fill::new(color));
                };
                let mut y = rect.y + rect.h;
                if bar.is_empty() { fill(paint, y - 2.0, 2.0, PRESS); }
                for (token, share) in bar.iter() {
                    y -= share * rect.h;
                    fill(paint, y, share * rect.h, *token);
                }
            });
        }
    });
    ui.a11y_name(&group, "Output tokens by CLI over the period");
    });
    ui.row(Node::row().w(Size::Grow).gap(S[1]).padding(Edges::ZERO.t(S[1])), |ui| {
        for (index, (label, _)) in period.labels.iter().enumerate() {
            // A name may run past its own bar: the ones beside it are empty.
            let cell = ui.node(index as i64, Node::stack().w(Size::Grow).h_px(if kit::phone() { 21.0 } else { 17.4 }));
            if !label.is_empty() {
                ui.within(&cell, &mut |ui| { ui.label(label, META.lines(1).role(Role::Unknown)); });
            }
        }
    });
    next.or(*pinned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_buckets_preserve_local_boundaries_and_reported_cost() {
        let hour = |start, agent, project, output_tokens, cost_micros| Hour { start, agent, project, output_tokens, cost_micros };
        let period = Period::prepare(
            Window {
                starts: &[0, 3600, 10_800],
                labels: ["A", "B", "C"].map(|name| (name.into(), format!("Hour {name}").into())).into(),
                end: 14_400,
            },
            &[
                hour(0, "codex", "api", 1000, 0),
                hour(7200, "codex", "", 600, 1_018_000),
                hour(10_800, "claude", "web", 300, -1),
                hour(14_400, "claude", "web", 300, -1),
            ],
            &|id| id,
        );
        assert_eq!(&*period.amounts[0], "2K");
        assert_eq!(&*period.cost, "$1.02 reported");
        assert_eq!(&*period.spoken[1], "Hour B: 600 tokens · codex 600");
        assert_eq!(period.series.iter().map(|own| (&*own.name, &*own.cells[0][1], &*own.cost)).collect::<Vec<_>>(), [("claude", "16%", ""), ("codex", "84%", "$1.02")]);
        assert_eq!(period.projects[0], ["api", "1K", "53%"].map(Box::from));
        assert_eq!(period.bars[2].as_ref(), [(harness_color("claude"), 0.3)]);
        assert_eq!([dollars(1_234_567_000_000), dollars(8_260_000)].map(String::from), ["$1,234,567", "$8.26"]);
        assert_eq!([tokens(1_240_000), tokens(2_500_000_000)], ["1.2M", "2.50B"]);
    }
}
