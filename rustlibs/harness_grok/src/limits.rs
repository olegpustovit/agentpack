use super::{input_bytes, PLAN};
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [percent, period, billing] = fields::<3>(input)?;
    let used = percent.parse::<f64>().ok()?.clamp(0., 100.);
    if !used.is_finite() {
        return None;
    }
    let reset = if period.is_empty() { billing } else { period };
    let mut reply = PLAN.with(Output::take);
    write!(
        reply,
        "plan\0included-credits\0Included credits\0{used}\0{}\0\0{reset}\0",
        100. - used
    )
    .unwrap();
    Some(publish(reply))
}

fn fields<const N: usize>(input: &[ApBuf]) -> Option<[&str; N]> {
    let input: &[ApBuf; N] = input.try_into().ok()?;
    let mut result = [""; N];
    for (field, slot) in input.iter().zip(&mut result) {
        let bytes = unsafe { input_bytes(field) };
        if bytes.len() > 256 << 10 || bytes.contains(&0) {
            return None;
        }
        *slot = std::str::from_utf8(bytes).ok()?;
    }
    Some(result)
}

#[cfg(test)]
pub(super) const FIXTURE: [&[u8]; 3] = [b"12.5", b"2026-03-04T00:00:00Z", b"2026-02-01T00:00:00Z"];

#[cfg(test)]
#[test]
fn limit_window_matches_fixture() {
    let input = FIXTURE.map(|s| ApBuf {
        ptr: s.as_ptr().cast_mut(),
        len: s.len(),
    });
    let result = project(&input).unwrap();
    let bytes = unsafe { input_bytes(&result) };
    assert_eq!(
        std::str::from_utf8(bytes)
            .unwrap()
            .split('\0')
            .collect::<Vec<_>>(),
        [
            "plan",
            "included-credits",
            "Included credits",
            "12.5",
            "87.5",
            "",
            "2026-03-04T00:00:00Z",
            ""
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
