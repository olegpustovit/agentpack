use crate::lock::quoted_into;
use std::fmt::Write;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) enum Text {
    Input(usize, usize),
    Decoded(usize, usize),
    Literal(&'static str),
    Directory,
}

#[derive(Default)]
pub(crate) struct TextScratch {
    decoded: String,
    array: Vec<Text>,
}

pub(crate) struct Document<'a> {
    pub(crate) input: &'a str,
    pub(crate) directory: &'a str,
}

impl TextScratch {
    pub(crate) fn clear(&mut self) {
        erase(&mut self.decoded);
        self.array.clear();
    }

    pub(crate) fn store(&mut self, value: &str) -> Text {
        let start = self.decoded.len();
        self.decoded.push_str(value);
        Text::Decoded(start, self.decoded.len())
    }

    pub(crate) fn store_strings(&mut self, array: &toml_edit::Array) -> Option<Range<usize>> {
        let start = self.array.len();
        for value in array {
            let text = self.store(value.as_str()?);
            self.array.push(text);
        }
        Some(start..self.array.len())
    }
}

impl<'a> Document<'a> {
    pub(crate) fn borrow(&self, value: &'a str) -> Text {
        let start = value.as_ptr().addr() - self.input.as_ptr().addr();
        Text::Input(start, start + value.len())
    }

    pub(crate) fn quoted(
        &self,
        scratch: &mut TextScratch,
        value: &'a str,
    ) -> Option<(Text, &'a str)> {
        let start = scratch.decoded.len();
        let (plain, tail) = quoted_into(value, &mut scratch.decoded)?;
        let text = plain.map_or_else(
            || Text::Decoded(start, scratch.decoded.len()),
            |plain| self.borrow(plain),
        );
        Some((text, tail))
    }

    pub(crate) fn array(
        &self,
        scratch: &mut TextScratch,
        rest: &mut &'a str,
    ) -> Option<Range<usize>> {
        *rest = space(rest.strip_prefix('[')?);
        let start = scratch.array.len();
        while !rest.starts_with(']') {
            let (value, tail) = self.quoted(scratch, rest)?;
            scratch.array.push(value);
            *rest = space(tail);
            if rest.starts_with(']') {
                break;
            }
            *rest = space(rest.strip_prefix(',')?);
        }
        *rest = space(rest.strip_prefix(']')?);
        Some(start..scratch.array.len())
    }

    pub(crate) fn get<'b>(&self, scratch: &'b TextScratch, text: Text) -> &'b str
    where
        'a: 'b,
    {
        match text {
            Text::Input(start, end) => &self.input[start..end],
            Text::Decoded(start, end) => &scratch.decoded[start..end],
            Text::Literal(value) => value,
            Text::Directory => self.directory,
        }
    }

    pub(crate) fn strings<'b>(
        &'b self,
        scratch: &'b TextScratch,
        range: Range<usize>,
    ) -> impl Iterator<Item = &'b str> {
        scratch.array[range]
            .iter()
            .map(|&text| self.get(scratch, text))
    }
}

pub(crate) fn space(value: &str) -> &str {
    value.trim_start_matches([' ', '\t'])
}

pub(crate) fn erase(value: &mut String) {
    // Zero bytes are UTF-8. Reused storage can contain an MCP credential.
    unsafe { value.as_mut_vec().fill(0) };
    value.clear();
}

pub(crate) fn syntax_error(data: &[u8], out: &mut String) {
    let location = std::str::from_utf8(data)
        .ok()
        .and_then(|text| toml_edit::Document::parse(text).err())
        .and_then(|error| error.span())
        .map(|span| span.start);
    out.push_str(r#"{"error":"invalidToml""#);
    if let Some(offset) = location {
        let before = &data[..offset.min(data.len())];
        let line = before.iter().filter(|&&byte| byte == b'\n').count() + 1;
        let column = before
            .iter()
            .rev()
            .take_while(|&&byte| byte != b'\n')
            .count()
            + 1;
        write!(out, r#","line":{line},"column":{column}"#).unwrap();
    }
    out.push('}');
}
