use super::{buffer, recycle};

const DIGITS: [u8; 256] = {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut digits = [u8::MAX; 256];
    let mut i = 0;
    while i < alphabet.len() {
        digits[alphabet[i] as usize] = i as u8;
        i += 1;
    }
    digits
};

pub(super) fn decode(input: &[u8]) -> Option<Box<[u8]>> {
    // Same native input bound as agentCredentialLimit in the Go adapter.
    const MAX_ENCODED: usize = (1usize << 20).div_ceil(3) * 4;
    if !input.len().is_multiple_of(4) || input.len() > MAX_ENCODED {
        return None;
    }
    let padding = if input.ends_with(b"==") {
        2
    } else {
        usize::from(input.ends_with(b"="))
    };
    let mut output = buffer(input.len() / 4 * 3 - padding)?;
    if decode_into(input, &mut output).is_none() {
        recycle(output);
        return None;
    }
    Some(output)
}

fn decode_into(input: &[u8], output: &mut [u8]) -> Option<()> {
    let (groups, _) = input.as_chunks::<4>();
    let (decoded, tail) = output.as_chunks_mut::<3>();
    let mut seen = 0;
    for (group, target) in groups.iter().zip(decoded) {
        let [a, b, c, d] = group.map(|byte| DIGITS[byte as usize]);
        seen |= a | b | c | d;
        *target = [a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d];
    }
    if let Some((first, rest)) = tail.split_first_mut() {
        let &[a, b, c, _] = groups.last()?;
        let a = DIGITS[a as usize];
        let b = DIGITS[b as usize];
        seen |= a | b;
        *first = a << 2 | b >> 4;
        if let [second] = rest {
            let c = DIGITS[c as usize];
            seen |= c;
            *second = b << 4 | c >> 2;
        }
    }
    (seen < 64).then_some(())
}
