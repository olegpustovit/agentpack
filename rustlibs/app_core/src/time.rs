//! Gateway timestamps, and the short times the lists show.

use crate::text::Text;

/// Gateway timestamps are UTC, with an optional fractional second.
pub fn utc_time_ms(timestamp: &str) -> Option<u64> {
    let utc = timestamp.strip_suffix('Z').or_else(|| timestamp.strip_suffix("+00:00"))?;
    let (date, time) = utc.split_once('T')?;
    let (year, date) = date.split_once('-')?;
    let (month, day) = date.split_once('-')?;
    let year = u64::from(year.parse::<u16>().ok()?);
    let month = month.parse::<usize>().ok()?.checked_sub(1)?;
    let day = u64::from(day.parse::<u8>().ok()?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let months = [31, 28 + u64::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1970..=9999).contains(&year) || !(1..=*months.get(month)?).contains(&day) {
        return None;
    }
    let leap_years = |year| year / 4 - year / 100 + year / 400;
    let days = (year - 1970) * 365 + (leap_years(year - 1) - leap_years(1969))
        + months[..month].iter().sum::<u64>() + day - 1;

    let (hour, time) = time.split_once(':')?;
    let (minute, second) = time.split_once(':')?;
    let (second, fraction) = second.split_once('.').unwrap_or((second, ""));
    let (hour, minute, second) = (hour.parse::<u8>().ok()?, minute.parse::<u8>().ok()?, second.parse::<u8>().ok()?);
    if hour >= 24 || minute >= 60 || second >= 60 || !fraction.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let millis = fraction.bytes().chain(std::iter::repeat(b'0')).take(3)
        .fold(0_u64, |value, digit| value * 10 + u64::from(digit - b'0'));
    Some((days * 86_400 + u64::from(hour) * 3_600 + u64::from(minute) * 60 + u64::from(second)) * 1000 + millis)
}

/// Now, in milliseconds since 1970.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

/// "now", "4 m", "3 h", "12 d": how long ago `at` was.
pub fn short_age(at: u64, now: u64) -> Text {
    let minutes = (now.saturating_sub(at) + 30_000) / 60_000;
    match minutes {
        0 => "now".into(),
        1..60 => crate::text!("{minutes} m"),
        _ => match (minutes + 30) / 60 {
            hours @ 0..48 => crate::text!("{hours} h"),
            hours => crate::text!("{} d", (hours + 12) / 24),
        },
    }
}

/// How long until [`short_age`] of `at` reads differently.
pub fn next_age(at: u64, now: u64) -> u64 {
    const MINUTE: u64 = 60_000;
    let age = now.saturating_sub(at) + MINUTE / 2;
    let (age, step) = match age / MINUTE {
        0..60 => (age, MINUTE),
        minutes if minutes + 30 < 48 * 60 => (age + 30 * MINUTE, 60 * MINUTE),
        _ => (age + 30 * MINUTE + 12 * 60 * MINUTE, 24 * 60 * MINUTE),
    };
    step - age % step
}

/// "45s", "12m 05s", "1h 30m".
pub fn clock(ms: u64) -> Text {
    let seconds = ms / 1000;
    match seconds / 60 {
        0 => crate::text!("{seconds}s"),
        minutes @ 1..60 => crate::text!("{minutes}m {:02}s", seconds % 60),
        minutes => crate::text!("{}h {:02}m", minutes / 60, minutes % 60),
    }
}

static LOCAL_MIDNIGHT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The host names one local midnight, in milliseconds; until then local times are UTC.
pub fn set_local_midnight(ms: u64) { LOCAL_MIDNIGHT.store(ms, std::sync::atomic::Ordering::Relaxed); }

/// "17:59" on this machine's clock.
// shortcut: one offset for every day, an hour off across a clock change; ask the host per time when that matters.
pub fn local_clock(ms: u64) -> Text {
    const DAY: i64 = 86_400_000;
    let minutes = (ms as i64 - LOCAL_MIDNIGHT.load(std::sync::atomic::Ordering::Relaxed) as i64).rem_euclid(DAY) / 60_000;
    crate::text!("{:02}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
#[test]
fn gateway_time_accepts_utc_and_rejects_an_invalid_day() {
    assert_eq!(utc_time_ms("2000-02-29T00:00:00.045+00:00"), Some(951_782_400_045));
    assert_eq!(utc_time_ms("2100-02-29T00:00:00Z"), None);
    assert_eq!(utc_time_ms("2026-01-01T25:00:00Z"), None);
}

#[cfg(test)]
#[test]
fn short_times_round_like_the_web() {
    let ages = [0, 29, 30, 59 * 60 + 29, 90 * 60, 47 * 3600, 48 * 3600].map(|seconds| short_age(0, seconds * 1000));
    assert_eq!(ages, ["now", "now", "1 m", "59 m", "2 h", "47 h", "2 d"]);
    for age in [0, 29_999, 59 * 60_000, 100 * 60_000, 47 * 3_600_000 + 1_800_000, 100 * 3_600_000] {
        let next = next_age(0, age);
        assert_eq!(short_age(0, age + next - 1), short_age(0, age));
        assert_ne!(short_age(0, age + next), short_age(0, age));
    }
    assert_eq!([45_000, 725_000, 5_400_000].map(clock), ["45s", "12m 05s", "1h 30m"]);
}
