use std::{collections::BTreeMap, sync::Arc};

use pxui::geom::Rgba;
use pxui::theme::ColorToken;
use pxui::ui::{Node, Segment, Size};
use pxui::{Column, Fill, Label, Scrubber, Segmented, Stroke, Table, TableHead, TableState, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Range {
    Day,
    Week,
    Month,
}

impl Range {
    const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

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
}

pub struct Hour<'a> {
    pub start: i64,
    pub agent: &'a str,
    pub output_tokens: u64,
    pub cost_micros: i64,
}

/// Local calendar buckets, expressed as Unix seconds. The source supplies labels and
/// boundaries together so a daylight saving transition keeps its actual duration.
pub struct Window<'a> {
    pub starts: &'a [i64],
    pub labels: &'a [&'a str],
    pub end: i64,
}

#[derive(Default)]
pub struct Period {
    points: Arc<[(f32, f32)]>,
    buckets: Vec<Box<str>>,
    total: Box<str>,
    reported_cost: Option<Box<str>>,
    agents: Vec<[Box<str>; 3]>,
}

impl Period {
    /// Builds the chart and its formatted labels alongside the data read, outside the UI frame.
    pub fn prepare(window: Window<'_>, hours: &[Hour<'_>]) -> Self {
        let Some(&first) = window.starts.first() else {
            return Self::default();
        };
        let mut totals = vec![0u64; window.starts.len()];
        let mut agents = BTreeMap::<&str, (u64, u64)>::new();
        for hour in hours
            .iter()
            .filter(|row| row.start >= first && row.start < window.end)
        {
            let bucket = window.starts.partition_point(|start| *start <= hour.start) - 1;
            totals[bucket] = totals[bucket].saturating_add(hour.output_tokens);
            let (tokens, cost) = agents.entry(hour.agent).or_default();
            *tokens = tokens.saturating_add(hour.output_tokens);
            *cost = cost.saturating_add(hour.cost_micros.max(0) as u64);
        }
        let total = totals.iter().copied().fold(0u64, u64::saturating_add);
        let maximum = totals.iter().copied().max().unwrap_or_default().max(1) as f32;
        let intervals = totals.len().saturating_sub(1).max(1) as f32;
        let points = totals
            .iter()
            .enumerate()
            .map(|(index, tokens)| (index as f32 / intervals, 1.0 - *tokens as f32 / maximum))
            .collect();
        let buckets = totals
            .iter()
            .enumerate()
            .map(|(index, tokens)| {
                let label = window.labels.get(index).copied().unwrap_or("");
                format!("{label} · {} output tokens", number(*tokens)).into_boxed_str()
            })
            .collect();
        let reported_cost = agents
            .values()
            .map(|(_, cost)| *cost)
            .fold(0, u64::saturating_add);
        let mut agents: Vec<_> = agents.into_iter().collect();
        agents.sort_by(|(_, a), (_, b)| b.0.cmp(&a.0));
        let agents = agents
            .into_iter()
            .map(|(name, (tokens, cost))| {
                [
                    name.into(),
                    number(tokens).into(),
                    if cost > 0 {
                        dollars(cost)
                    } else {
                        "—".into()
                    },
                ]
            })
            .collect();
        Self {
            points,
            buckets,
            total: number(total).into(),
            reported_cost: (reported_cost > 0)
                .then(|| format!("{} reported", dollars(reported_cost)).into()),
            agents,
        }
    }
}

fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

fn dollars(micros: u64) -> Box<str> {
    let cents = micros.saturating_add(5_000) / 10_000;
    format!("{}{}.{:02}", '$', number(cents / 100), cents % 100).into()
}

/// Text resolved on data changes. An unavailable limit keeps its own state label.
pub struct AgentLimit {
    pub agent: Box<str>,
    pub window: Box<str>,
    pub usage: Box<str>,
    pub reset: Box<str>,
}

#[derive(Default)]
pub struct UsageReport {
    pub day: Period,
    pub week: Period,
    pub month: Period,
    pub limits: Vec<AgentLimit>,
}

#[derive(Default)]
pub(super) struct Usage {
    report: UsageReport,
    agents: TableState,
    limits: TableState,
    scrub: [Option<usize>; 3],
}

const CHART: &str = "Output tokens over time";
const INK: Rgba = Rgba::token(ColorToken::ACCENT);
const ROW_HEIGHT: f32 = 28.0;
const TABLE: Table = Table::DEFAULT
    .row_h(ROW_HEIGHT)
    .head(TableHead::DEFAULT.h_px(ROW_HEIGHT));

fn table_frame(rows: usize) -> Node {
    Node::column()
        .w(Size::Grow)
        .h_px((rows.min(8) + 1) as f32 * ROW_HEIGHT + 2.0)
}

impl Usage {
    pub(super) fn new(report: UsageReport) -> Self {
        Self {
            report,
            ..Self::default()
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, range: Range) -> Option<Range> {
        ui.label("Usage", Label::TITLE);
        let segments = [
            Segment::new("Today"),
            Segment::new("This week"),
            Segment::new("This month"),
        ];
        let next = ui
            .segmented(
                "usage-range",
                &segments,
                Some(range as usize),
                &Segmented::DEFAULT.name("Usage range"),
            )
            .chosen;
        if !self.report.limits.is_empty() {
            self.draw_limits(ui);
        }
        let period = match range {
            Range::Day => &self.report.day,
            Range::Week => &self.report.week,
            Range::Month => &self.report.month,
        };
        ui.label("Output tokens", Label::BODY);
        if period.total.is_empty() {
            ui.label("Usage is unavailable.", Label::BODY);
        } else {
            ui.label(&period.total, Label::TITLE);
            if let Some(cost) = &period.reported_cost {
                ui.label(cost, Label::CAPTION);
            }
            if !period.points.is_empty() {
                chart(ui, period, &mut self.scrub[range as usize]);
            }
            if !period.agents.is_empty() {
                const COLUMNS: [Column; 3] = [
                    Column::new("Agent").share(1.0),
                    Column::new("Output tokens").w_px(128.0),
                    Column::new("Reported cost").w_px(128.0),
                ];
                ui.column(table_frame(period.agents.len()), |ui| {
                    ui.table(
                        "usage-agents",
                        &COLUMNS,
                        period.agents.len(),
                        &|i| i as i64,
                        &mut self.agents,
                        &TABLE,
                        &mut |ui, row, column, _| {
                            ui.item_text(&period.agents[row][column]);
                        },
                    );
                });
            }
        }
        next.map(|index| Range::ALL[index])
            .filter(|chosen| *chosen != range)
    }

    fn draw_limits(&mut self, ui: &mut Ui) {
        const COLUMNS: [Column; 4] = [
            Column::new("Agent").share(1.0),
            Column::new("Window").share(1.0),
            Column::new("Used").w_px(92.0),
            Column::new("Resets").share(1.0),
        ];
        ui.label("Limits", Label::TITLE);
        let rows = &self.report.limits;
        ui.column(table_frame(rows.len()), |ui| {
            ui.table(
                "usage-limits",
                &COLUMNS,
                rows.len(),
                &|i| i as i64,
                &mut self.limits,
                &TABLE,
                &mut |ui, row, col, _| {
                    let row = &rows[row];
                    ui.item_text([&row.agent, &row.window, &row.usage, &row.reset][col]);
                },
            );
        });
    }
}

fn chart(ui: &mut Ui, period: &Period, pinned: &mut Option<usize>) {
    let last = period.points.len() - 1;
    let control = ui.scrub(
        "usage-chart",
        pinned.unwrap_or(last) as f32,
        0.0..=last as f32,
        &Scrubber::DEFAULT.name(CHART),
    );
    let handle = control.response.handle;
    ui.set_node_layout(&handle, &Node::DEFAULT.w(Size::Grow).h_px(144.0));
    let signal = ui.signal(&handle);
    let rect = ui.rect(&handle);
    if let Some(commit) = control.commit {
        let index = commit.round() as usize;
        *pinned = if signal.clicked && *pinned == Some(index) {
            None
        } else {
            Some(index)
        };
    }
    let hovered = (signal.hovered && rect.w > 0.0).then(|| {
        let fraction = ((signal.pointer.0 - rect.x) / rect.w).clamp(0.0, 1.0);
        (fraction * last as f32).round() as usize
    });
    let selected = control
        .preview
        .map(|value| value.round() as usize)
        .or(hovered)
        .or(*pinned);
    let points = Arc::clone(&period.points);
    ui.canvas(&handle, move |paint, rect| {
        let at = |(x, y): (f32, f32)| (rect.x + x * rect.w, rect.y + 4.0 + y * (rect.h - 8.0));
        for segment in points.windows(2) {
            paint.line(at(segment[0]), at(segment[1]), Stroke::new(INK).width(2.0));
        }
        if let Some(point) = selected.and_then(|index| points.get(index)) {
            let (x, y) = at(*point);
            paint.line((x, rect.y), (x, rect.y + rect.h), Stroke::new(INK));
            paint.circle((x, y), 3.0, Some(Fill::new(INK)), None);
        }
    });
    ui.label(
        selected
            .and_then(|index| period.buckets.get(index))
            .map_or(" ", |label| label.as_ref()),
        Label::CAPTION,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_buckets_preserve_local_boundaries_and_reported_cost() {
        let period = Period::prepare(
            Window {
                starts: &[0, 3600, 10_800],
                labels: &["A", "B", "C"],
                end: 14_400,
            },
            &[
                Hour {
                    start: 0,
                    agent: "Codex",
                    output_tokens: 1000,
                    cost_micros: 0,
                },
                Hour {
                    start: 7200,
                    agent: "Codex",
                    output_tokens: 600,
                    cost_micros: 1_018_000,
                },
                Hour {
                    start: 10_800,
                    agent: "Claude Code",
                    output_tokens: 300,
                    cost_micros: -1,
                },
                Hour {
                    start: 14_400,
                    agent: "Claude Code",
                    output_tokens: 300,
                    cost_micros: -1,
                },
            ],
        );
        assert_eq!(&*period.total, "1,900");
        assert_eq!(period.reported_cost.as_deref(), Some("$1.02 reported"));
        assert_eq!(&*period.buckets[1], "B · 600 output tokens");
        assert_eq!(&*period.agents[0][2], "$1.02");
        assert_eq!(&*period.agents[1][2], "—");
    }
}
