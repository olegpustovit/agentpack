use regex_automata::{
    nfa::thompson::pikevm::{Cache, PikeVM},
    util::{captures::Captures, iter::Searcher},
    Input, Match, Span,
};
use std::ops::Range;

// Order is the combined Go expression's precedence.
const ENCODINGS: &[&str] = &[
    r"%[0-9A-Fa-f]{2}(?:.*%[0-9A-Fa-f]{2})?",
    r"(?:(?:U\+[0-9A-Fa-f]{4}(?:[\t\n\f\r ]|$))+|(?:\\{1,2}[uU][0-9A-Fa-f]{4})+)",
    r"[0-9A-Fa-f]{32,}",
    r"[0-9A-Za-z_/+\-]{16,}={0,2}",
];

pub(super) struct Segment {
    pub decoded: Range<usize>,
    encoded: Range<usize>,
}

impl Segment {
    pub fn contains(&self, span: Span) -> bool {
        self.decoded.start <= span.start && span.end <= self.decoded.end
    }

    pub fn original(&self, span: Span) -> Range<usize> {
        self.encoded.start - self.decoded.start.saturating_sub(span.start)
            ..self.encoded.end + span.end.saturating_sub(self.decoded.end)
    }
}

pub(super) struct Decoder {
    re: PikeVM,
    cache: Cache,
    captures: Captures,
}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        let re = PikeVM::new_many(ENCODINGS).map_err(|e| e.to_string())?;
        let cache = super::vm_cache(&re)?;
        let captures = re.create_captures();
        Ok(Self {
            re,
            cache,
            captures,
        })
    }

    pub fn decode(&mut self, input: &str, output: &mut Vec<u8>, segments: &mut Vec<Segment>) {
        let mut matches = Searcher::new(Input::new(input));
        let mut next = || {
            matches.advance(|input| {
                self.re.search(&mut self.cache, input, &mut self.captures);
                Ok(self.captures.get_match())
            })
        };
        let mut previous: Option<Match> = None;
        let mut current = next();
        let mut copied = 0;
        while let Some(found) = current {
            current = next();
            // Go treats touching ranges as overlapping as well.
            let shadowed = previous
                .is_some_and(|p| p.end() >= found.start() && p.pattern() < found.pattern())
                || current
                    .is_some_and(|n| found.end() >= n.start() && n.pattern() < found.pattern());
            previous = Some(found);
            if shadowed {
                continue;
            }
            let saved = output.len();
            let encoded = &input.as_bytes()[found.range()];
            let good = match found.pattern().as_usize() {
                0 => percent(encoded, output),
                1 => unicode(encoded, output),
                2 => hex(encoded, output),
                _ => base64(encoded, output),
            };
            if good && saved != output.len() {
                let gap = &input.as_bytes()[copied..found.start()];
                output.extend_from_slice(gap);
                output[saved..].rotate_right(gap.len());
                segments.push(Segment {
                    encoded: found.range(),
                    decoded: saved + gap.len()..output.len(),
                });
                copied = found.end();
            } else {
                super::super::wipe(&mut output[saved..]);
                output.truncate(saved);
            }
        }
        if !segments.is_empty() {
            output.extend_from_slice(&input.as_bytes()[copied..]);
        }
    }
}

fn printable(byte: u8) -> bool {
    (9..127).contains(&byte)
}

fn nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(pair: &[u8]) -> Option<u8> {
    Some(nibble(pair[0])? * 16 + nibble(pair[1])?)
}

fn hex(input: &[u8], output: &mut Vec<u8>) -> bool {
    if input.len() % 2 != 0 || !input.iter().any(u8::is_ascii_digit) {
        return false;
    }
    for pair in input.chunks_exact(2) {
        let byte = hex_byte(pair).expect("hex match");
        if !printable(byte) {
            return false;
        }
        output.push(byte);
    }
    true
}

fn percent(input: &[u8], output: &mut Vec<u8>) -> bool {
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%' && i + 2 < input.len() {
            if let Some(byte) = hex_byte(&input[i + 1..i + 3]) {
                if !printable(byte) {
                    return false;
                }
                output.push(byte);
                i += 3;
                continue;
            }
        }
        output.push(input[i]);
        i += 1;
    }
    true
}

fn unicode(input: &[u8], output: &mut Vec<u8>) -> bool {
    let codepoints = input[0] == b'U';
    let mut rest = input;
    while !rest.is_empty() {
        let prefix = if rest.starts_with(b"\\\\") { 3 } else { 2 };
        let digits = &rest[prefix..prefix + 4];
        let high = hex_byte(digits).unwrap();
        let low = hex_byte(&digits[2..]).unwrap();
        let c = char::from_u32(u32::from(u16::from_be_bytes([high, low])))
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        output.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        rest = &rest[prefix + 4..];
        if codepoints && !rest.is_empty() {
            rest = &rest[1..];
        }
    }
    true
}

fn base64(input: &[u8], output: &mut Vec<u8>) -> bool {
    if !input
        .iter()
        .any(|b| matches!(b, b'0'..=b'9' | b'+' | b'/' | b'-' | b'_'))
    {
        return false;
    }
    let standard = !input.iter().any(|b| matches!(b, b'-' | b'_')) && input.len() % 4 == 0;
    let url = !input.iter().any(|b| matches!(b, b'+' | b'/' | b'=')) && input.len() % 4 != 1;
    if !standard && !url {
        return false;
    }
    let raw = input.strip_suffix(b"=").unwrap_or(input);
    let raw = raw.strip_suffix(b"=").unwrap_or(raw);
    let mut acc = 0u16;
    let mut bits = 0;
    for &b in raw {
        let digit = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return false,
        };
        acc = (acc << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            let byte = (acc >> bits) as u8;
            if !printable(byte) {
                return false;
            }
            output.push(byte);
        }
    }
    true
}
