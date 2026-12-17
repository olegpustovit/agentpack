#[derive(Clone, Copy, Default)]
pub(super) struct JsonString<'a> {
    pub(super) raw: &'a [u8],
    pub(super) len: usize,
}

impl<'a> JsonString<'a> {
    pub(super) fn read(input: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let raw = input.strip_prefix(b"\"")?;
        let mut offset = 0;
        let mut len = 0;
        while let Some(&byte) = raw.get(offset) {
            match byte {
                b'"' => {
                    return Some((
                        Self {
                            raw: &raw[..offset],
                            len,
                        },
                        &raw[offset + 1..],
                    ))
                }
                b'\\' => {
                    let (value, consumed) = escape(&raw[offset + 1..])?;
                    offset += consumed + 1;
                    len += value.len_utf8();
                }
                0..=31 => return None,
                _ => {
                    offset += 1;
                    len += 1;
                }
            }
        }
        None
    }

    pub(super) fn write(self, mut output: &mut [u8]) {
        let mut next = self.raw;
        while let Some(offset) = next.iter().position(|&b| b == b'\\') {
            let (value, consumed) = escape(&next[offset + 1..]).expect("validated string escape");
            output[..offset].copy_from_slice(&next[..offset]);
            value.encode_utf8(&mut output[offset..]);
            output = &mut output[offset + value.len_utf8()..];
            next = &next[offset + consumed + 1..];
        }
        output.copy_from_slice(next);
    }
}

fn escape(input: &[u8]) -> Option<(char, usize)> {
    let value = match *input.first()? {
        b'"' => '"',
        b'\\' => '\\',
        b'/' => '/',
        b'b' => '\x08',
        b'f' => '\x0c',
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        b'u' => {
            let hex = input.get(1..5)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let scalar = u32::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            // Go's compatibility reader also handles surrogate pairs and replacements.
            return Some((char::from_u32(scalar)?, 5));
        }
        _ => return None,
    };
    Some((value, 1))
}

pub(super) fn frame<'a>(next: &mut &'a mut [u8], len: usize) -> &'a mut [u8] {
    let (prefix, rest) = std::mem::take(next).split_at_mut(4);
    prefix.copy_from_slice(&(len as u32).to_le_bytes());
    let (value, rest) = rest.split_at_mut(len);
    *next = rest;
    value
}

pub(super) fn nullable_string(input: Option<&[u8]>) -> Option<JsonString<'_>> {
    match input {
        None | Some(b"null") => Some(JsonString::default()),
        Some(input) => {
            let (value, rest) = JsonString::read(input)?;
            rest.is_empty().then_some(value)
        }
    }
}

// shortcut: the bounded reader handles ordinary credential cells in any field order.
// Compatibility decoding owns Go's case-fold, duplicate-key and surrogate rules.
pub(super) fn fields<'a, const N: usize>(
    mut input: &'a [u8],
    keys: [&[u8]; N],
) -> Option<[Option<&'a [u8]>; N]> {
    let mut result = [None; N];
    object(&mut input, 0, |key, value| {
        if !key.raw.is_ascii()
            || key
                .raw
                .iter()
                .any(|b| b.is_ascii_uppercase() || *b == b'\\')
        {
            return None;
        }
        if let Some(index) = keys.iter().position(|&entry| entry == key.raw) {
            if result[index].replace(value).is_some() {
                return None;
            }
        }
        Some(())
    })?;
    whitespace(input).is_empty().then_some(result)
}

pub(super) fn object<'a>(
    input: &mut &'a [u8],
    depth: usize,
    mut visit: impl FnMut(JsonString<'a>, &'a [u8]) -> Option<()>,
) -> Option<()> {
    *input = whitespace(input).strip_prefix(b"{")?;
    sequence(input, b'}', |input| {
        let (key, tail) = JsonString::read(input)?;
        let start = whitespace(whitespace(tail).strip_prefix(b":")?);
        *input = start;
        skip(input, depth + 1)?;
        visit(key, &start[..start.len() - input.len()])
    })
}

fn sequence<'a>(
    input: &mut &'a [u8],
    close: u8,
    mut read: impl FnMut(&mut &'a [u8]) -> Option<()>,
) -> Option<()> {
    *input = whitespace(input);
    if let Some(rest) = input.strip_prefix(&[close]) {
        *input = rest;
        return Some(());
    }
    loop {
        read(input)?;
        let tail = whitespace(input);
        if let Some(rest) = tail.strip_prefix(&[close]) {
            *input = rest;
            return Some(());
        }
        *input = whitespace(tail.strip_prefix(b",")?);
    }
}

fn skip(input: &mut &[u8], depth: usize) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    match *input.first()? {
        b'"' => *input = JsonString::read(input)?.1,
        b'{' => object(input, depth, |_, _| Some(()))?,
        b'[' => {
            *input = &input[1..];
            sequence(input, b']', |input| skip(input, depth + 1))?;
        }
        b't' => *input = input.strip_prefix(b"true")?,
        b'f' => *input = input.strip_prefix(b"false")?,
        b'n' => *input = input.strip_prefix(b"null")?,
        _ => *input = number(input)?,
    }
    Some(())
}

fn number(mut input: &[u8]) -> Option<&[u8]> {
    fn digits(input: &[u8]) -> (&[u8], &[u8]) {
        input.split_at(input.iter().take_while(|b| b.is_ascii_digit()).count())
    }
    input = input.strip_prefix(b"-").unwrap_or(input);
    let (integer, mut tail) = digits(input);
    if integer.is_empty() || (integer.len() > 1 && integer[0] == b'0') {
        return None;
    }
    if let Some(value) = tail.strip_prefix(b".") {
        let (fraction, rest) = digits(value);
        if fraction.is_empty() {
            return None;
        }
        tail = rest;
    }
    if matches!(tail.first(), Some(b'e' | b'E')) {
        let value = &tail[1..];
        let value = if matches!(value.first(), Some(b'+' | b'-')) {
            &value[1..]
        } else {
            value
        };
        let (exponent, rest) = digits(value);
        if exponent.is_empty() {
            return None;
        }
        tail = rest;
    }
    Some(tail)
}

pub(super) fn whitespace(input: &[u8]) -> &[u8] {
    &input[input
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .count()..]
}
