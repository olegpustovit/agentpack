use super::{input_bytes, PLAN};
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [mode, percent, limit, remaining, reset] = fields::<5>(input)?;
    let (id, label) = match mode {
        "included" => ("cursor/included", "Included usage"),
        "auto" => ("cursor/auto", "Auto models"),
        "api" => ("cursor/api", "API models"),
        "on-demand" => ("cursor/on-demand", "On-demand spending limit"),
        _ => return None,
    };
    let used = if !percent.is_empty() {
        percent.parse::<f64>().ok()?
    } else {
        let limit = limit.parse::<f64>().ok()?;
        if limit <= 0. {
            return None;
        }
        100. * (1. - remaining.parse::<f64>().ok()? / limit)
    }
    .clamp(0., 100.);
    if !used.is_finite() {
        return None;
    }
    let reset = reset.parse::<i64>().ok().filter(|n| *n > 0);
    let mut reply = PLAN.with(Output::take);
    write!(reply, "plan\0{id}\0{label}\0{used}\0{}\0\0", 100. - used).unwrap();
    if let Some(reset) = reset {
        write!(reply, "ms:{reset}").unwrap();
    }
    reply.push(0);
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
pub(super) const FIXTURE: [&[u8]; 5] = [b"included", b"", b"100", b"40", b"1700000000000"];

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
            "cursor/included",
            "Included usage",
            "60",
            "40",
            "",
            "ms:1700000000000",
            ""
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
