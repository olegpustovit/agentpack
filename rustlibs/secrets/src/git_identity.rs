// shortcut: the native projection recognizes compact Git cells in writer order,
// with the compatibility reader handling other encoding/json shapes.
use ap_abi::ERR_FAILED;

pub(crate) const COMPAT: i32 = 3;
pub(crate) const MAX_RECORD: usize = 64 * 1024;

pub(crate) fn project(body: &[u8], expected: i64) -> Result<Box<[u8]>, i32> {
    let (generation, fields, aliases) = parse(body).ok_or(COMPAT)?;
    if generation != expected {
        return Err(ERR_FAILED);
    }
    let len = fields.iter().chain(&aliases).map(|s| 4 + s.len).sum();
    let mut output = super::buffer(len).ok_or(ERR_FAILED)?;
    let mut next = output.as_mut();
    for value in fields.iter().chain(&aliases) {
        let (prefix, rest) = next.split_at_mut(4);
        prefix.copy_from_slice(&(value.len as u32).to_le_bytes());
        let (decoded, rest) = rest.split_at_mut(value.len);
        value.write(decoded);
        next = rest;
    }
    Ok(output)
}

fn parse(body: &[u8]) -> Option<(i64, [JsonString<'_>; 4], Vec<JsonString<'_>>)> {
    std::str::from_utf8(body).ok()?;
    let mut next = body.strip_prefix(b"{")?;
    // Wire order is ssh_private, ssh_public, gh_token, gh_login. Delivery
    // omits the verified emails, noreply, scopes, and key registration flag.
    let mut fields = [JsonString { raw: &[], len: 0 }; 4];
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
        next = strings(value, |_| {})?;
    }
    if let Some(value) = next.strip_prefix(b"\"gh_noreply\":") {
        next = JsonString::read(value)?.1.strip_prefix(b",")?;
    }
    if let Some(value) = next.strip_prefix(b"\"gh_scopes\":") {
        next = strings(value, |_| {})?;
    }
    let mut aliases = Vec::new();
    if let Some(value) = next.strip_prefix(b"\"gh_ssh_aliases\":") {
        // The canonical writer omits empty arrays. Preserve that distinction
        // for cells which deliberately encode an empty, non-nil alias list.
        if value.starts_with(b"[]") {
            return None;
        }
        next = strings(value, |alias| aliases.push(alias))?;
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
    ))
}

fn strings<'a>(input: &'a [u8], mut visit: impl FnMut(JsonString<'a>)) -> Option<&'a [u8]> {
    let mut next = input.strip_prefix(b"[")?;
    if let Some(rest) = next.strip_prefix(b"],") {
        return Some(rest);
    }
    loop {
        let (value, rest) = JsonString::read(next)?;
        visit(value);
        if let Some(rest) = rest.strip_prefix(b"],") {
            return Some(rest);
        }
        next = rest.strip_prefix(b",")?;
    }
}

#[derive(Clone, Copy)]
struct JsonString<'a> {
    raw: &'a [u8],
    len: usize,
}

impl<'a> JsonString<'a> {
    fn read(input: &'a [u8]) -> Option<(Self, &'a [u8])> {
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

    fn write(self, mut output: &mut [u8]) {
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
