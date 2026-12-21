use jiff::{Span, Timestamp, tz::TimeZone};
use std::ffi::CStr;

pub(super) struct Boundaries {
    pub starts: [i64; 33],
    pub marks: [u8; 32],
    pub count: usize,
}

pub(super) fn boundaries(range: i32, now: i64, zone: Option<&CStr>) -> Option<Boundaries> {
    let zone = match zone {
        Some(zone) => TimeZone::get(zone.to_str().ok()?).ok()?,
        None => TimeZone::system(),
    };
    let today = Timestamp::from_second(now)
        .ok()?
        .to_zoned_datetime(zone.clone())
        .date();
    let (first, span, step) = match range {
        0 => (today, Span::new().days(1), Span::new().hours(1)),
        1 => (
            today
                .checked_sub(Span::new().days(today.weekday().to_monday_zero_offset()))
                .ok()?,
            Span::new().days(7),
            Span::new().days(1),
        ),
        _ => (
            today.first_of_month(),
            Span::new().months(1),
            Span::new().days(1),
        ),
    };
    let end = first
        .checked_add(span)
        .ok()?
        .to_zoned_datetime(zone.clone())
        .ok()?;
    let mut cursor = first.to_zoned_datetime(zone).ok()?;
    let mut result = Boundaries {
        starts: [0; 33],
        marks: [0; 32],
        count: 0,
    };
    while cursor < end && result.count < result.marks.len() {
        result.starts[result.count] = cursor.timestamp().as_second();
        result.marks[result.count] = if range == 0 {
            cursor.hour()
        } else {
            cursor.day()
        } as u8;
        result.count += 1;
        cursor = cursor.checked_add(step).ok()?;
    }
    result.starts[result.count] = end.timestamp().as_second();
    Some(result)
}

#[cfg(test)]
#[test]
fn usage_calendar_uses_monday_and_preserves_a_repeated_hour() {
    let zone = c"America/New_York";
    let day = boundaries(0, 1_793_552_400, Some(zone)).unwrap();
    assert_eq!(day.count, 25);
    assert_eq!(&day.marks[..4], &[0, 1, 1, 2]);
    let week = boundaries(1, 1_793_552_400, Some(zone)).unwrap();
    assert_eq!(week.count, 7);
    assert_eq!(week.starts[week.count] - week.starts[0], 7 * 86_400 + 3600);
}
