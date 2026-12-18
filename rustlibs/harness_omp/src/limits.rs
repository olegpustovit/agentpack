use super::{input_bytes, PLAN};
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [provider, index, id, label, used_fraction, remaining_fraction, used, limit, unit, remaining, duration, reset] =
        fields::<12>(input)?;
    let number = |value: &str| value.parse::<f64>().ok().filter(|n| n.is_finite());
    let amount = match (
        number(used_fraction),
        number(remaining_fraction),
        number(limit).filter(|n| *n > 0.),
        number(used),
        number(remaining),
    ) {
        (Some(used), _, _, _, _) => Some(used * 100.),
        (_, Some(remaining), _, _, _) => Some((1. - remaining) * 100.),
        (_, _, Some(limit), Some(used), _) => Some(used / limit * 100.),
        (_, _, Some(limit), _, Some(remaining)) => Some((1. - remaining / limit) * 100.),
        (_, _, _, Some(used), _) if unit == "percent" => Some(used),
        (_, _, _, _, Some(remaining)) if unit == "percent" => Some(100. - remaining),
        _ => None,
    };
    let mut reply = PLAN.with(Output::take);
    write!(
        reply,
        "plan\0{provider}:{index}:{id}\0{provider} account {index}: {label}\0"
    )
    .unwrap();
    if let Some(amount) = amount {
        let used = amount.clamp(0., 100.);
        write!(reply, "{used}\0{}", 100. - used).unwrap();
    } else {
        reply.push(0);
    }
    reply.push(0);
    if let Ok(duration) = duration.parse::<i64>() {
        write!(reply, "{}", duration / 1000).unwrap();
    }
    reply.push(0);
    if let Ok(reset) = reset.parse::<i64>() {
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
pub(super) const FIXTURE: [&[u8]; 12] = [
    b"Claude",
    b"2",
    b"now",
    b"Now",
    b"",
    b"",
    b"1",
    b"4",
    b"percent",
    b"2",
    b"300000",
    b"1700000000000",
];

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
            "Claude:2:now",
            "Claude account 2: Now",
            "25",
            "75",
            "300",
            "ms:1700000000000",
            ""
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
