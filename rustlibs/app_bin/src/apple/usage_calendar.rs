use std::ffi::CStr;
use std::os::raw::c_char;

unsafe extern "C" {
    safe fn ap_usage_whole_day_clock() -> bool;
    fn ap_usage_boundaries(
        range: i32,
        now: i64,
        zone: *const c_char,
        starts: *mut i64,
        marks: *mut u8,
    ) -> usize;
}

pub(crate) fn whole_day_clock() -> bool { ap_usage_whole_day_clock() }

pub(crate) struct Boundaries {
    pub starts: [i64; 33],
    pub marks: [u8; 32],
    pub count: usize,
}

pub(crate) fn boundaries(range: i32, now: i64, zone: Option<&CStr>) -> Option<Boundaries> {
    let mut starts = [0; 33];
    let mut marks = [0; 32];
    let zone = zone.map_or(std::ptr::null(), CStr::as_ptr);
    // The shim writes at most 32 buckets and one final boundary while borrowing zone.
    let count =
        unsafe { ap_usage_boundaries(range, now, zone, starts.as_mut_ptr(), marks.as_mut_ptr()) };
    (1..=marks.len()).contains(&count).then_some(Boundaries {
        starts,
        marks,
        count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
