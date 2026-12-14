use super::{buffer, bytes, ApBuf};

/// Input descriptors must remain readable for both passes.
pub(super) unsafe fn encode(pairs: &[ApBuf]) -> Option<Box<[u8]>> {
    if !pairs.len().is_multiple_of(2) {
        return None;
    }
    // Measure first so the only output allocation is the wiped ABI buffer.
    let mut len = 0usize;
    unsafe {
        render(pairs, |piece| {
            len = len.checked_add(piece.len())?;
            Some(())
        })
    }?;
    let mut output = buffer(len)?;
    let mut offset = 0;
    unsafe {
        render(pairs, |piece| {
            let end = offset + piece.len();
            output[offset..end].copy_from_slice(piece);
            offset = end;
            Some(())
        })
    }?;
    Some(output)
}

unsafe fn render(pairs: &[ApBuf], mut write: impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
    write(b"{")?;
    for (i, pair) in pairs.chunks_exact(2).enumerate() {
        if i != 0 {
            write(b",")?;
        }
        quote(unsafe { bytes(&pair[0]) }?, &mut write)?;
        write(b":")?;
        quote(unsafe { bytes(&pair[1]) }?, &mut write)?;
    }
    write(b"}")
}

fn quote(input: &[u8], write: &mut impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    write(b"\"")?;
    for ch in std::str::from_utf8(input).ok()?.chars() {
        match ch {
            '"' => write(br#"\""#)?,
            '\\' => write(br"\\")?,
            '\n' => write(br"\n")?,
            '\r' => write(br"\r")?,
            '\t' => write(br"\t")?,
            '\u{8}' => write(br"\b")?,
            '\u{c}' => write(br"\f")?,
            '\0'..='\u{1f}' | '<' | '>' | '&' => {
                let byte = ch as usize;
                write(&[b'\\', b'u', b'0', b'0', HEX[byte >> 4], HEX[byte & 15]])?;
            }
            '\u{2028}' => write(br"\u2028")?,
            '\u{2029}' => write(br"\u2029")?,
            _ => write(ch.encode_utf8(&mut [0; 4]).as_bytes())?,
        }
    }
    write(b"\"")
}
