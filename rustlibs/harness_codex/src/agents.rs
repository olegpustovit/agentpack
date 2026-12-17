use ap_abi::{
    output::{publish, reclaim, Output},
    ApBuf, ERR_OK, ERR_UNSUPPORTED,
};
use std::io::Write;

pub(super) const TAG: &[u8] = b"agent\0";
thread_local! {
    static AGENT: Output = const { Output::new() };
}

pub(super) unsafe fn render(
    name: &[u8],
    description: &[u8],
    instructions: &[u8],
    out: *mut ApBuf,
) -> i32 {
    let fields = [
        (b"description = ".as_slice(), description),
        (b"developer_instructions = ", instructions),
        (b"name = ", name),
    ];
    if name
        .len()
        .saturating_add(description.len())
        .saturating_add(instructions.len())
        > super::MAX_PLAN
        || fields
            .iter()
            .any(|(_, text)| std::str::from_utf8(text).is_err())
    {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = AGENT.with(Output::take);
    buffer.extend_from_slice(TAG);
    for (key, text) in fields {
        buffer.extend_from_slice(key);
        quoted(&mut buffer, text);
        buffer.push(b'\n');
    }
    if buffer.len() > super::MAX_PLAN {
        AGENT.with(|slot| slot.recycle(buffer));
        return ERR_UNSUPPORTED;
    }
    unsafe { out.write(publish(buffer)) };
    ERR_OK
}

pub(super) fn quoted(buffer: &mut Vec<u8>, value: &[u8]) {
    // Use the canonical TOML forms of the Go writer for valid UTF-8 input.
    if value
        .iter()
        .all(|&b| b >= b' ' && !matches!(b, b'\'' | 0x7f))
    {
        buffer.push(b'\'');
        buffer.extend_from_slice(value);
        buffer.push(b'\'');
        return;
    }
    buffer.push(b'"');
    for &byte in value {
        let escaped: &[u8] = match byte {
            b'"' => br#"\""#,
            b'\\' => br"\\",
            b'\n' => br"\n",
            b'\r' => br"\r",
            b'\t' => br"\t",
            8 => br"\b",
            12 => br"\f",
            0..=31 | 127 => {
                write!(buffer, "\\u{byte:04X}").unwrap();
                continue;
            }
            _ => {
                buffer.push(byte);
                continue;
            }
        };
        buffer.extend_from_slice(escaped);
    }
    buffer.push(b'"');
}

pub(super) unsafe fn free(buf: ApBuf) {
    let mut bytes = unsafe { reclaim(buf) };
    bytes.fill(0);
    let _ = AGENT.try_with(|slot| slot.recycle(bytes));
}
