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
