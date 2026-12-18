use super::{input_bytes, PLAN};
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [group, id, label, fraction, reset] = fields::<5>(input)?;
    let fraction = fraction.parse::<f64>().ok()?;
    if !fraction.is_finite() {
        return None;
    }
    let remaining = (fraction * 100.).clamp(0., 100.);
    let (reset, note) = if fraction >= 1. {
        ("", "starts on first use")
    } else {
        (reset, "")
    };
    let mut reply = PLAN.with(Output::take);
    write!(
        reply,
        "plan\0{group}/{id}\0{group} · {label}\0{}\0{remaining}\0\0{reset}\0{note}",
        100. - remaining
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
pub(super) const FIXTURE: [&[u8]; 5] =
    [b"Gemini", b"pro", b"Pro", b"0.25", b"2026-01-02T03:04:05Z"];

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
            "Gemini/pro",
            "Gemini · Pro",
            "75",
            "25",
            "",
            "2026-01-02T03:04:05Z",
            ""
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
