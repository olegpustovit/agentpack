use super::{buffer, bytes, wipe, ApBuf};

const REDACTED: &[u8] = b"[redacted]";

/// Input descriptors describe the output text followed by the tracked JSON-escaped values.
pub(super) unsafe fn mcp_vault_match(inputs: &[ApBuf]) -> Option<bool> {
    const MAX_PATTERNS: usize = 256;
    const MAX_WORK: usize = 16 << 20;
    const MAX_PATTERN_BYTES: usize = 2 << 20;

    let (data, patterns) = inputs.split_first()?;
    if patterns.is_empty() || patterns.len() > MAX_PATTERNS || data.len > MAX_WORK / patterns.len()
    {
        return None;
    }
    let text = std::str::from_utf8(unsafe { bytes(data) }?).ok()?;
    let mut remaining = MAX_PATTERN_BYTES;
    let mut matched = false;
    for pattern in patterns {
        remaining = remaining.checked_sub(pattern.len)?;
        let pattern = std::str::from_utf8(unsafe { bytes(pattern) }?).ok()?;
        matched = matched || text.contains(pattern);
    }
    Some(matched)
}

pub(super) fn github(text: &[u8], token: &[u8]) -> Option<Box<[u8]>> {
    if token.is_empty() {
        let mut output = buffer(text.len())?;
        output.copy_from_slice(text);
        return Some(output);
    }
    let mut basic = basic_token(token)?;
    let result = replace(text, token).and_then(|mut raw_redacted| {
        // Match the Go sequence even when the literal token overlaps its Basic form.
        let output = replace(&raw_redacted, &basic);
        wipe(&mut raw_redacted);
        output
    });
    wipe(&mut basic);
    result
}

fn basic_token(token: &[u8]) -> Option<Box<[u8]>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    // "x-access-token:" is exactly 15 bytes, so its Base64 prefix ends at a block boundary.
    const PREFIX: &[u8] = b"eC1hY2Nlc3MtdG9rZW46";
    let len = token.len().div_ceil(3).checked_mul(4)?;
    let mut output = buffer(PREFIX.len().checked_add(len)?)?;
    let (prefix, suffix) = output.split_at_mut(PREFIX.len());
    prefix.copy_from_slice(PREFIX);
    for (input, encoded) in token.chunks(3).zip(suffix.chunks_exact_mut(4)) {
        let a = usize::from(input[0]);
        let b = usize::from(*input.get(1).unwrap_or(&0));
        let c = usize::from(*input.get(2).unwrap_or(&0));
        encoded[0] = ALPHABET[a >> 2];
        encoded[1] = ALPHABET[((a & 3) << 4) | (b >> 4)];
        encoded[2] = if input.len() >= 2 {
            ALPHABET[((b & 15) << 2) | (c >> 6)]
        } else {
            b'='
        };
        encoded[3] = if input.len() == 3 {
            ALPHABET[c & 63]
        } else {
            b'='
        };
    }
    Some(output)
}

fn offsets<'a>(input: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let mut cursor = 0;
    std::iter::from_fn(move || {
        let at = cursor
            + input[cursor..]
                .windows(needle.len())
                .position(|part| part == needle)?;
        cursor = at + needle.len();
        Some(at)
    })
}

fn replace(input: &[u8], needle: &[u8]) -> Option<Box<[u8]>> {
    let count = offsets(input, needle).count();
    let kept = input.len() - count * needle.len();
    let mut output = buffer(kept.checked_add(count.checked_mul(REDACTED.len())?)?)?;
    let mut source = 0;
    let mut target = 0;
    for at in offsets(input, needle) {
        let end = target + (at - source);
        output[target..end].copy_from_slice(&input[source..at]);
        target = end + REDACTED.len();
        output[end..target].copy_from_slice(REDACTED);
        source = at + needle.len();
    }
    output[target..].copy_from_slice(&input[source..]);
    Some(output)
}
