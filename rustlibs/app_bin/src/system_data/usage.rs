#[cfg(any(target_os = "macos", target_os = "ios"))]
use crate::apple::usage_calendar;
#[cfg(target_os = "linux")]
#[path = "../usage_calendar_linux.rs"]
mod usage_calendar;

use super::{basename, harness_name, relative_time};
use app_core::time::utc_time_ms;
use app_core::client::{Client, Error, ErrorKind};
use app_core::readers::{agents::SharedSignInState, limits as read};
use app_ui::system;
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};
use usage_calendar::{boundaries, Boundaries};

pub(super) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];

/// A moment in the viewer's time zone, read from the platform calendar the usage buckets use.
struct Local {
    year: i64,
    month: usize,
    day: u8,
    weekday: usize,
    hour: u8,
    seconds: i64,
}

fn bucket(bounds: &Boundaries, at: i64) -> usize {
    bounds.starts[..bounds.count].partition_point(|start| *start <= at).saturating_sub(1)
}

fn local(at: i64) -> Option<Local> {
    let (day, week, month) = (boundaries(0, at, None)?, boundaries(1, at, None)?, boundaries(2, at, None)?);
    // The middle of a month is in that month in every zone.
    let days = (month.starts[0] + 14 * 86_400).div_euclid(86_400) + 719_468;
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let number = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let hour = bucket(&day, at);
    Some(Local {
        year: year_of_era + days.div_euclid(146_097) * 400 + i64::from(number <= 2),
        month: number as usize - 1,
        day: month.marks[bucket(&month, at)],
        weekday: bucket(&week, at),
        hour: day.marks[hour],
        seconds: at - day.starts[hour],
    })
}

/// An hour as the system's clock writes it: the number, its least width and what follows the time.
fn written(hour: u8) -> (u8, usize, &'static str) {
    static WHOLE_DAY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    hour_on(hour, *WHOLE_DAY.get_or_init(|| !cfg!(test) && usage_calendar::whole_day_clock()))
}

fn hour_on(hour: u8, whole_day: bool) -> (u8, usize, &'static str) {
    if whole_day { (hour, 2, "") } else { ((hour + 11) % 12 + 1, 1, if hour < 12 { " AM" } else { " PM" }) }
}

/// The local time of day the web shows beside a reply, "02:32 PM" or "14:32".
pub(crate) fn time_of_day(ms: i64) -> String {
    let Some(at) = local(ms / 1000) else { return String::new() };
    let (hour, _, half) = written(at.hour);
    format!("{hour:02}:{:02}{half}", at.seconds / 60)
}

/// Tells the views what this machine's clock shows.
pub(crate) fn set_local_time() {
    let now = app_core::time::now_ms();
    if let Some(day) = boundaries(0, (now / 1000) as i64, None) { app_core::time::set_local_midnight(day.starts[0] as u64 * 1000); }
}

/// "9:05 PM" or "21:05"
pub(super) fn clock(at: i64) -> Option<app_core::text::Text> {
    let time = local(at)?;
    let (hour, width, half) = written(time.hour);
    Some(app_core::text!("{hour:0width$}:{:02}{half}", time.seconds / 60))
}

/// "12/22/2026, 8:47:25 PM"
pub(super) fn full_time(at: i64) -> String {
    let Some(time) = local(at) else { return String::new() };
    let (hour, width, half) = written(time.hour);
    format!("{}/{}/{}, {hour:0width$}:{:02}:{:02}{half}", time.month + 1, time.day, time.year, time.seconds / 60, time.seconds % 60)
}

fn windows(limit: &read::Limit) -> &[read::Window] {
    limit.windows.as_deref().unwrap_or_default()
}

fn observed(limit: &read::Limit) -> i64 {
    seconds(Some(&limit.observed_at)).unwrap_or(0)
}

fn seconds(time: Option<&str>) -> Option<i64> {
    Some((utc_time_ms(time?)? / 1000) as i64)
}

fn left(window: &read::Window) -> Option<f64> {
    window.remaining_percent.or_else(|| window.used_percent.map(|used| 100.0 - used)).map(|left| left.clamp(0.0, 100.0))
}

fn reset(window: &read::Window) -> Option<i64> {
    seconds(window.reset_at.as_deref())
}

fn passed(window: &read::Window, now: i64) -> bool {
    reset(window).is_some_and(|at| at <= now)
}

fn until(seconds: i64) -> String {
    let minutes = ((seconds + 59) / 60).max(1);
    let hours = minutes / 60;
    if minutes < 60 {
        format!("{minutes} m")
    } else if hours < 48 {
        format!("{hours} h {} m", minutes % 60)
    } else {
        format!("{} d {} h", hours / 24, hours % 24)
    }
}

/// The shortest way to say when a window comes back: minutes under an hour, then the clock, the weekday, the date.
fn reset_text(window: &read::Window, now: i64) -> String {
    let Some(at) = reset(window) else { return window.reset_text.as_deref().unwrap_or_default().into() };
    let ahead = at - now;
    if ahead <= 0 {
        return "refreshing…".into();
    }
    if ahead < 3_600 {
        return format!("resets in {}", until(ahead));
    }
    let (Some(time), Some(clock)) = (local(at), clock(at)) else { return String::new() };
    if ahead < 86_400 {
        format!("resets {clock}")
    } else if ahead < 6 * 86_400 {
        format!("resets {} {clock}", &WEEKDAYS[time.weekday][..3])
    } else {
        format!("resets {} {}", &MONTHS[time.month][..3], time.day)
    }
}

/// When the window runs out at the pace used since it opened, if that is before its reset.
fn runs_out_in(window: &read::Window, now: i64) -> Option<i64> {
    let (reset, left) = (reset(window)?, left(window).filter(|left| *left > 0.0)?);
    let ahead = reset - now;
    let elapsed = window.duration_seconds.filter(|seconds| *seconds > 0)? - ahead;
    let used = 100.0 - left;
    if ahead <= 0 || elapsed <= 0 || used <= 0.0 {
        return None;
    }
    let end = (left / used * elapsed as f64) as i64;
    (end < ahead).then_some(end)
}

fn limit_window(window: &read::Window, observed: i64, first: bool, now: i64) -> system::LimitWindow {
    let old = observed > 0 && now - observed > 3_600;
    let (reset, pace) = if old {
        (format!("as of {}", relative_time(observed, now)), None)
    } else {
        (reset_text(window, now), (!passed(window, now)).then(|| runs_out_in(window, now)).flatten())
    };
    let left = left(window).unwrap_or(0.0);
    system::LimitWindow {
        left: left as f32,
        percent: format!("{}%{}", left.round(), if first { " left" } else { "" }).into(),
        label: window.label.clone(),
        reset: if reset.is_empty() { "".into() } else { format!(" · {reset}").into() },
        pace: pace.map(|end| format!("runs out in ~{}", until(end)).into()),
    }
}

fn missing(limit: &read::Limit) -> bool {
    limit.error.as_deref().is_some_and(|error| error.ends_with("CLI not found"))
}

fn needs_login(limit: &read::Limit) -> bool {
    let error = limit.error.as_deref().unwrap_or_default().to_ascii_lowercase();
    limit.state.as_ref() == "error"
        && ["login", "signin", "sign in", "sign-in", "authentication", "signed out"].iter().any(|word| error.contains(word))
}

/// One row per CLI account: the newest usable reading, its tightest window first and at most two more.
fn agent_limits(limits: &[read::Limit], signed_out: &[Box<str>], now: i64) -> Vec<system::AgentLimit> {
    let mut providers = BTreeMap::<(usize, &str), Vec<&read::Limit>>::new();
    // Oh My Pi borrows the Codex and Cursor accounts, which have their own rows.
    for limit in limits.iter().filter(|limit| limit.harness.as_ref() != "omp" && !missing(limit)) {
        providers.entry((system::cli_rank(&limit.harness), &limit.harness)).or_default().push(limit);
    }
    providers.into_iter().filter_map(|((_, harness), reports)| {
        let newest = reports.iter().filter(|limit| limit.state.as_ref() == "available" && !windows(limit).is_empty())
            .max_by_key(|limit| (windows(limit).iter().any(|window| !passed(window, now)), observed(limit)));
        let tightest = |current: bool| newest.and_then(|limit| windows(limit).iter()
            .filter(|window| left(window).is_some() && (!current || !passed(window, now)))
            .min_by(|a, b| left(a).partial_cmp(&left(b)).unwrap()));
        let first = tightest(true).or_else(|| tightest(false));
        if first.is_none() && !reports.iter().any(|limit| needs_login(limit)) {
            return None;
        }
        let mut shown = Vec::new();
        if let (Some(limit), Some(first), false) = (newest, first, signed_out.iter().any(|name| name.as_ref() == harness)) {
            let mut rest: Vec<_> = windows(limit).iter()
                .filter(|window| !std::ptr::eq(*window, first) && left(window).is_some_and(|left| left.round() < 100.0)).collect();
            rest.sort_by(|a, b| left(a).partial_cmp(&left(b)).unwrap());
            shown = std::iter::once(first).chain(rest.into_iter().take(2)).enumerate()
                .map(|(index, window)| limit_window(window, observed(limit), index == 0, now)).collect();
        }
        Some(system::AgentLimit { harness: harness.into(), name: harness_name(harness).into(), windows: shown })
    }).collect()
}

pub(super) fn usage(client: &mut Client) -> Result<system::UsageReport, Error> {
    let now = now();
    let calendar = [0, 1, 2].map(|range| boundaries(range, now, None));
    let [Some(day), Some(week), Some(month)] = calendar else {
        return Err(ErrorKind::InvalidResponse.into());
    };
    let from = day.starts[0].min(week.starts[0]).min(month.starts[0]);
    let end = day.starts[day.count].max(week.starts[week.count]).max(month.starts[month.count]);
    let data = client.usage(from, end)?;
    // A folder ID is unique per machine only, so a project is its folder name.
    let sessions = data.sessions.unwrap_or_default();
    let folders: HashMap<_, _> = sessions.iter()
        .map(|row| ((&row.metrics.node_id, &row.metrics.folder_id), basename(&row.directory))).collect();
    let hours: Vec<_> = data.hourly.as_deref().unwrap_or_default().iter()
        .map(|row| system::Hour {
            start: row.hour,
            agent: &row.metrics.harness,
            project: folders.get(&(&row.metrics.node_id, &row.metrics.folder_id)).copied().unwrap_or_default(),
            output_tokens: row.metrics.output_tokens,
            cost_micros: row.metrics.cost_micros,
        })
        .collect();
    let first = local(month.starts[0]).ok_or(ErrorKind::InvalidResponse)?;
    let month_name = &MONTHS[first.month][..3];
    let labels = |range: usize, bounds: &Boundaries| -> Vec<(Box<str>, Box<str>)> {
        (0..bounds.count).map(|index| {
            let mark = bounds.marks[index];
            let hour = |mark| { let (hour, width, half) = written(mark); format!("{hour:0width$}{half}") };
            match range {
                0 => (
                    if index % 6 == 0 { hour(mark).into() } else { "".into() },
                    format!("{}–{}", hour(mark), hour(if index + 1 < bounds.count { bounds.marks[index + 1] } else { 0 })).into(),
                ),
                1 => {
                    let date = local(bounds.starts[index]);
                    let weekday = WEEKDAYS[index % 7];
                    let long = date.map_or(String::new(), |date| format!("{weekday}, {} {}", &MONTHS[date.month][..3], date.day));
                    (weekday[..3].into(), long.into())
                }
                _ => {
                    // The web names every seventh day, on a chart that has room for every fourth.
                    let short = if index % 28 == 0 { format!("{month_name} {mark}") } else { String::new() };
                    (short.into(), format!("{}, {month_name} {mark}", WEEKDAYS[(first.weekday + index) % 7]).into())
                }
            }
        }).collect()
    };
    let period = |range, bounds: Boundaries| system::Period::prepare(
        system::Window { starts: &bounds.starts[..bounds.count], labels: labels(range, &bounds), end: bounds.starts[bounds.count] },
        &hours,
        &harness_name,
    );
    let signed_out: Vec<_> = match client.shared_agent_sign_ins() {
        Ok(rows) => rows.into_iter().filter(|row| row.state == SharedSignInState::Expired).map(|row| row.harness).collect(),
        Err(error) if error.kind == ErrorKind::SignedOut => return Err(error),
        Err(_) => Vec::new(),
    };
    // shortcut: the sign-in runs on this gateway, look for the CLI on other machines when this one lacks it.
    let accounts = if signed_out.is_empty() { Vec::new() } else { client.agents(None, false).unwrap_or_default() };
    let limits = client.limits(None)?;
    let mut machines = client.nodes()?;
    let local_node = client.identity()?.node;
    machines.retain(|node| node.id != local_node.id);
    let name = |id: &str| std::iter::once(&local_node).chain(&machines).find(|node| node.id.as_ref() == id).map_or_else(|| id.into(), |node| node.name.clone());
    let reporting = data.coverage.unwrap_or_default().iter().filter(|row| row.state.as_ref() == "pending").map(|row| name(&row.node_id)).collect();
    let offline: Vec<_> = machines.iter().filter(|node| !node.online).map(|node| node.name.as_ref()).collect();
    Ok(system::UsageReport {
        periods: [period(0, day), period(1, week), period(2, month)],
        signed_out: signed_out.iter().map(|harness| {
            let methods: Vec<_> = accounts.iter().find(|row| row.harness == *harness).and_then(|row| row.methods.as_deref()).unwrap_or_default().iter()
                .map(|method| (method.id.clone(), method.label.clone())).collect();
            let name = harness_name(harness);
            (format!("{name} is signed out").into(), system::SignIn::new(harness, name, &local_node.name, None, false, &methods))
        }).collect(),
        limits: Some(Box::new(move |now| agent_limits(&limits, &signed_out, now))),
        reporting,
        offline: (!offline.is_empty()).then(|| format!("May be missing recent turns from {}.", offline.join(", ")).into()),
    })
}

#[cfg(test)]
#[test]
fn hours_follow_the_systems_clock() {
    let write = |hour, whole_day| { let (hour, width, half) = hour_on(hour, whole_day); format!("{hour:0width$}:05{half}") };
    assert_eq!([0, 9, 12, 21].map(|hour| write(hour, false)), ["12:05 AM", "9:05 AM", "12:05 PM", "9:05 PM"]);
    assert_eq!([0, 9, 12, 21].map(|hour| write(hour, true)), ["00:05", "09:05", "12:05", "21:05"]);
}

#[cfg(test)]
#[test]
fn limits_lead_with_the_tightest_window_and_name_when_it_ends() {
    let window = |label: &str, left: f64, reset: &str, hours: i64| read::Window {
        label: label.into(), remaining_percent: Some(left), reset_at: Some(reset.into()), duration_seconds: Some(hours * 3600), ..Default::default()
    };
    let limit = |harness: &str, windows| read::Limit {
        harness: harness.into(), state: "available".into(), observed_at: "2026-03-04T11:50:00Z".into(), windows: Some(windows), ..Default::default()
    };
    let now = (utc_time_ms("2026-03-04T12:00:00Z").unwrap() / 1000) as i64;
    let limits = [
        limit("codex", vec![window("5-hour", 100.0, "2026-03-04T14:00:00Z", 5)]),
        limit("claude", vec![window("Weekly", 60.0, "2026-03-04T12:30:00Z", 168), window("5-hour", 10.0, "2026-03-04T12:59:30Z", 5), window("Opus", 99.8, "2026-03-04T14:00:00Z", 5)]),
        read::Limit { harness: "grok".into(), state: "error".into(), error: Some("grok: CLI not found".into()), ..Default::default() },
        read::Limit { harness: "cursor".into(), state: "error".into(), error: Some("Not logged in: run login".into()), ..Default::default() },
    ];
    let rows = agent_limits(&limits, &[], now);
    assert_eq!(rows.iter().map(|row| row.harness.as_ref()).collect::<Vec<_>>(), ["claude", "codex", "cursor"]);
    let claude = &rows[0].windows;
    assert_eq!(claude.iter().map(|row| row.percent.as_ref()).collect::<Vec<_>>(), ["10% left", "60%"]);
    assert_eq!(claude[0].reset.as_ref(), " · resets in 1 h 0 m");
    assert_eq!(claude[0].pace.as_deref(), Some("runs out in ~27 m"));
    assert!(claude[1].pace.is_none());
    assert!(rows[2].windows.is_empty());
    assert!(agent_limits(&limits, &["claude".into()], now)[0].windows.is_empty());
    assert_eq!(agent_limits(&limits, &[], now + 7200)[0].windows[0].reset.as_ref(), " · as of 2 hours ago");
    assert_eq!(until(3 * 86_400 + 3_600), "3 d 1 h");
}
