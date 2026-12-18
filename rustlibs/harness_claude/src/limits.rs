use super::{input_bytes, PLAN};
use ap_abi::{
    output::{publish, Output},
    ApBuf,
};
use std::io::Write;

// The host supplies decoded wire fields. These bytes project one provider window.
pub(super) fn project(input: &[ApBuf]) -> Option<ApBuf> {
    let [line] = fields::<1>(input)?;
    let (label, suffix) = line.trim().split_once(':')?;
    if label
        .get(..8)
        .is_none_or(|word| !word.eq_ignore_ascii_case("current "))
        || label.len() == 8
    {
        return None;
    }
    let (percent, rest) = suffix
        .trim_start()
        .strip_prefix('<')
        .unwrap_or(suffix.trim_start())
        .split_once('%')?;
    let (whole, fraction) = percent.split_once('.').unwrap_or((percent, "0"));
    if [whole, fraction]
        .into_iter()
        .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let rest = rest.trim_start();
    if rest
        .get(..4)
        .is_none_or(|word| !word.eq_ignore_ascii_case("used"))
    {
        return None;
    }
    let reset = match rest[4..].trim_start() {
        "" => "",
        text => {
            let text = text.strip_prefix(['·', '•', '-'])?.trim_start();
            if text
                .get(..6)
                .is_none_or(|word| !word.eq_ignore_ascii_case("resets"))
                || !text[6..].starts_with(char::is_whitespace)
            {
                return None;
            }
            let text = text[6..].trim();
            if text.is_empty() {
                return None;
            }
            text
        }
    };
    let used = percent.parse::<f64>().ok()?.clamp(0., 100.);
    let mut reply = PLAN.with(Output::take);
    reply.extend_from_slice(b"plan\0");
    for char in label.chars().flat_map(char::to_lowercase) {
        match char {
            '(' | ')' => (),
            ' ' => reply.push(b'-'),
            char => write!(reply, "{char}").unwrap(),
        }
    }
    write!(reply, "\0{label}\0{used}\0{}\0\0\0{reset}", 100. - used).unwrap();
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
pub(super) const FIXTURE: [&[u8]; 1] = ["Current session: 23% used · resets in 2h".as_bytes()];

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
            "current-session",
            "Current session",
            "23",
            "77",
            "",
            "",
            "in 2h"
        ]
    );
    unsafe {
        drop(ap_abi::output::reclaim(result));
    }
}
