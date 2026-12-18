use super::input_bytes;
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

use ap_abi::output::reclaim;

thread_local! {
    static PLAN: Output = const { Output::new() };
}

pub(super) fn free(buffer: ApBuf) {
    if !buffer.ptr.is_null() && unsafe { input_bytes(&buffer) }.starts_with(b"plan\0") {
        let bytes = unsafe { reclaim(buffer) };
        PLAN.with(|slot| slot.recycle(bytes));
    }
}

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [id, percent, reset] = fields::<3>(input)?;
    if !matches!(id, "rolling" | "weekly" | "monthly") {
        return None;
    }
    let used = percent.parse::<f64>().ok()?.clamp(0., 100.);
    let reset = reset.parse::<f64>().ok()? as i64;
    if !used.is_finite() {
        return None;
    }
    let mut reply = PLAN.with(Output::take);
    write!(
        reply,
        "plan\0go/{id}\0Go {id}\0{used}\0{}\0\0ms:{reset}\0",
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
pub(super) const FIXTURE: [&[u8]; 3] = [b"weekly", b"99", b"1700000000000"];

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
            "go/weekly",
            "Go weekly",
            "99",
            "1",
            "",
            "ms:1700000000000",
            ""
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
