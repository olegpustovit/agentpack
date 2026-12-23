use jiff::{Span, Timestamp, tz::TimeZone};
use std::ffi::CStr;

/// Whether the locale of the session writes times without AM and PM; no locale keeps them, as the web did.
pub(super) fn whole_day_clock() -> bool {
    let name = ["LC_ALL", "LC_TIME", "LANG"].into_iter().filter_map(|key| std::env::var(key).ok()).find(|value| !value.is_empty());
    name.is_some_and(|name| whole_day_in(&name))
}

fn whole_day_in(name: &str) -> bool {
    use std::ffi::{c_char, c_int, c_void, CString};
    unsafe extern "C" {
        fn newlocale(mask: c_int, name: *const c_char, base: *mut c_void) -> *mut c_void;
        fn nl_langinfo_l(item: c_int, locale: *mut c_void) -> *const c_char;
        fn freelocale(locale: *mut c_void);
    }
    const LC_TIME_MASK: c_int = 1 << 2;
    const T_FMT: c_int = 0x2002A;
    let Some(name) = CString::new(name).ok().filter(|name| !matches!(name.to_bytes().split(|byte| *byte == b'.').next(), Some(b"C" | b"POSIX"))) else { return false };
    // SAFETY: the locale is made, read and freed here, and its format is copied before it is freed.
    unsafe {
        let locale = newlocale(LC_TIME_MASK, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() { return false; }
        let format = CStr::from_ptr(nl_langinfo_l(T_FMT, locale)).to_string_lossy().into_owned();
        freelocale(locale);
        ["%H", "%k", "%T", "%R"].iter().any(|hours| format.contains(hours))
    }
}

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
fn a_session_without_a_known_locale_keeps_am_and_pm() {
    assert!(!["C", "C.UTF-8", "POSIX", "no_SUCH.UTF-8"].into_iter().any(whole_day_in));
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
