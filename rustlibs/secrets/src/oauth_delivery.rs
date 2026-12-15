use super::{buffer, json_cell::JsonString, PROJECTION_COMPAT};
use ap_abi::ERR_FAILED;

pub(super) const INVALID_PAYLOAD: i32 = 4;

pub(super) fn project(body: &[u8], expected: i64) -> Result<Box<[u8]>, i32> {
    std::str::from_utf8(body).map_err(|_| PROJECTION_COMPAT)?;
    let [state] = fields(body, [b"state"]).ok_or(PROJECTION_COMPAT)?;
    let state = state.ok_or(INVALID_PAYLOAD)?;
    let [generation, status, renewer, headers, env, token] = if state == b"null" {
        [None; 6]
    } else {
        fields(
            state,
            [
                b"generation",
                b"status",
                b"renewer",
                b"headers",
                b"env",
                b"token",
            ],
        )
        .ok_or(PROJECTION_COMPAT)?
    };
    let generation = match generation {
        None | Some(b"null") => 0,
        Some(value) => std::str::from_utf8(value)
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or(INVALID_PAYLOAD)?,
    };
    if generation != expected {
        return Err(INVALID_PAYLOAD);
    }
    let status = nullable_string(status).ok_or(INVALID_PAYLOAD)?;
    let renewer = nullable_string(renewer).ok_or(INVALID_PAYLOAD)?;
    let (access, kind, issued, expiry) = match token {
        None | Some(b"null") => (None, JsonString::default(), None, None),
        Some(token) => {
            let [access, kind, issued, expiry] = fields(
                token,
                [b"access_token", b"token_type", b"issued_at", b"expiry"],
            )
            .ok_or(PROJECTION_COMPAT)?;
            (
                Some(nullable_string(access).ok_or(INVALID_PAYLOAD)?),
                nullable_string(kind).ok_or(INVALID_PAYLOAD)?,
                issued,
                expiry,
            )
        }
    };
    let headers = if access.is_some() {
        if let Some(mut map) = headers.filter(|value| *value != b"null") {
            // Go validates stored headers even when the access token replaces them.
            object(&mut map, 0, |_, value| {
                nullable_string(Some(value)).map(|_| ())
            })
            .ok_or(INVALID_PAYLOAD)?;
        }
        None
    } else {
        headers
    };
    let raw = [headers, env, issued, expiry].map(|field| field.unwrap_or_default());
    let scheme_len = if kind.len == 0 { 6 } else { kind.len };
    let authorization_len = access.map_or(0, |access| scheme_len + 1 + access.len);
    let len = 1
        + 7 * 4
        + authorization_len
        + status.len
        + renewer.len
        + raw.iter().map(|value| value.len()).sum::<usize>();
    let mut result = buffer(len).ok_or(ERR_FAILED)?;
    result[0] = u8::from(access.is_some_and(|access| access.len != 0));
    let mut next = &mut result[1..];
    let authorization = frame(&mut next, authorization_len);
    if let Some(access) = access {
        let (scheme, tail) = authorization.split_at_mut(scheme_len);
        if kind.len == 0 {
            scheme.copy_from_slice(b"Bearer");
        } else {
            kind.write(scheme);
            if scheme.eq_ignore_ascii_case(b"bearer") {
                scheme.copy_from_slice(b"Bearer");
            }
        }
        tail[0] = b' ';
        access.write(&mut tail[1..]);
    }
    for value in [status, renewer] {
        value.write(frame(&mut next, value.len));
    }
    for value in raw {
        frame(&mut next, value.len()).copy_from_slice(value);
    }
    Ok(result)
}

fn frame<'a>(next: &mut &'a mut [u8], len: usize) -> &'a mut [u8] {
    let (prefix, rest) = std::mem::take(next).split_at_mut(4);
    prefix.copy_from_slice(&(len as u32).to_le_bytes());
    let (value, rest) = rest.split_at_mut(len);
    *next = rest;
    value
}

fn nullable_string(input: Option<&[u8]>) -> Option<JsonString<'_>> {
    match input {
        None | Some(b"null") => Some(JsonString::default()),
        Some(input) => {
            let (value, rest) = JsonString::read(input)?;
            rest.is_empty().then_some(value)
        }
    }
}

// shortcut: the bounded reader handles ordinary OAuth cells in any field order.
// Compatibility decoding owns Go's case-fold, duplicate-key and surrogate rules.
fn fields<'a, const N: usize>(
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

fn object<'a>(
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

fn whitespace(input: &[u8]) -> &[u8] {
    &input[input
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .count()..]
}
