// shortcut: the native projection recognizes compact Git cells in writer order,
// with the compatibility reader handling other encoding/json shapes.
use super::{
    json_cell::{frame, JsonString},
    PROJECTION_COMPAT,
};
use ap_abi::ERR_FAILED;

pub(crate) fn project(body: &[u8], expected: i64) -> Result<Box<[u8]>, i32> {
    let (generation, fields, aliases, aliases_len) = parse(body).ok_or(PROJECTION_COMPAT)?;
    if generation != expected {
        return Err(ERR_FAILED);
    }
    let len = fields
        .iter()
        .try_fold(aliases_len, |acc, s| acc.checked_add(4)?.checked_add(s.len))
        .ok_or(ERR_FAILED)?;
    let mut output = super::buffer(len).ok_or(ERR_FAILED)?;
    let mut next = output.as_mut();
    for value in &fields {
        value.write(frame(&mut next, value.len));
    }
    if let Some(raw_aliases) = aliases {
        strings(raw_aliases, |alias| {
            alias.write(frame(&mut next, alias.len));
            Some(())
        })
        .expect("validated aliases");
    }
    Ok(output)
}

fn parse(body: &[u8]) -> Option<(i64, [JsonString<'_>; 4], Option<&[u8]>, usize)> {
    std::str::from_utf8(body).ok()?;
    let mut next = body.strip_prefix(b"{")?;
    // Wire order is ssh_private, ssh_public, gh_token, gh_login. Delivery
    // omits the verified emails, noreply, scopes, and key registration flag.
    let mut fields = [JsonString::default(); 4];
    for (field, prefix) in fields.iter_mut().zip([
        b"\"ssh_private\":".as_slice(),
        b"\"ssh_public\":",
        b"\"gh_token\":",
        b"\"gh_login\":",
    ]) {
        if let Some(value) = next.strip_prefix(prefix) {
            let (decoded, rest) = JsonString::read(value)?;
            *field = decoded;
            next = rest.strip_prefix(b",")?;
        }
    }
    if let Some(value) = next.strip_prefix(b"\"gh_verified_emails\":") {
        next = strings(value, |_| Some(()))?;
    }
    if let Some(value) = next.strip_prefix(b"\"gh_noreply\":") {
        next = JsonString::read(value)?.1.strip_prefix(b",")?;
    }
    if let Some(value) = next.strip_prefix(b"\"gh_scopes\":") {
        next = strings(value, |_| Some(()))?;
    }
    let mut aliases = None;
    let mut aliases_len = 0usize;
    if let Some(value) = next.strip_prefix(b"\"gh_ssh_aliases\":") {
        // The canonical writer omits empty arrays. Preserve that distinction
        // for cells which deliberately encode an empty, non-nil alias list.
        if value.starts_with(b"[]") {
            return None;
        }
        aliases = Some(value);
        next = strings(value, |alias| {
            aliases_len = aliases_len.checked_add(4)?.checked_add(alias.len)?;
            Some(())
        })?;
    }
    if let Some(value) = next.strip_prefix(b"\"key_on_github\":") {
        next = value
            .strip_prefix(b"true,")
            .or_else(|| value.strip_prefix(b"false,"))?;
    }
    let generation = next.strip_prefix(b"\"generation\":")?.strip_suffix(b"}")?;
    let digits = generation.strip_prefix(b"-").unwrap_or(generation);
    if !digits.iter().all(u8::is_ascii_digit) || (digits.len() > 1 && digits[0] == b'0') {
        return None;
    }
    Some((
        std::str::from_utf8(generation).ok()?.parse().ok()?,
        fields,
        aliases,
        aliases_len,
    ))
}

fn strings<'a>(
    input: &'a [u8],
    mut visit: impl FnMut(JsonString<'a>) -> Option<()>,
) -> Option<&'a [u8]> {
    let mut next = input.strip_prefix(b"[")?;
    if let Some(rest) = next.strip_prefix(b"],") {
        return Some(rest);
    }
    loop {
        let (value, rest) = JsonString::read(next)?;
        visit(value)?;
        if let Some(rest) = rest.strip_prefix(b"],") {
            return Some(rest);
        }
        next = rest.strip_prefix(b",")?;
    }
}
