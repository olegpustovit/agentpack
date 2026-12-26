use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, ops::Range};

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const CODE: u8 = 4;
pub const STRIKE: u8 = 8;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Link {
    Web(Box<str>),
    Session { node: Box<str>, id: Box<str> },
    TextFile(Box<str>),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub range: Range<usize>,
    pub flags: u8,
    pub link: Option<Link>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Block {
    Paragraph(Vec<Span>),
    Heading(u8, Vec<Span>),
    List(Option<u64>, Vec<Vec<Block>>),
    Code {
        language: Box<str>,
        range: Range<usize>,
        /// Styled words, from the start of the code.
        #[serde(default)]
        marks: Box<[crate::highlight::Mark]>,
    },
    Quote(Vec<Block>),
    Rule,
    Table(Vec<Vec<Vec<Span>>>),
    Image {
        url: Box<str>,
        alt: Vec<Span>,
    },
    SessionCard {
        node: Box<str>,
        id: Box<str>,
        name: Box<str>,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Markdown {
    pub text: String,
    pub blocks: Vec<Block>,
}

impl Markdown {
    pub(crate) fn heap_bytes(&self) -> usize {
        fn spans(values: &Vec<Span>) -> usize {
            values.capacity() * size_of::<Span>() + values.iter().map(|span| match &span.link {
                Some(Link::TextFile(path) | Link::Web(path)) => path.len(),
                Some(Link::Session { node, id }) => node.len() + id.len(),
                None => 0,
            }).sum::<usize>()
        }
        fn blocks(values: &Vec<Block>) -> usize {
            values.capacity() * size_of::<Block>() + values.iter().map(|block| match block {
                Block::Paragraph(line) | Block::Heading(_, line) => spans(line),
                Block::List(_, items) => items.capacity() * size_of::<Vec<Block>>()
                    + items.iter().map(blocks).sum::<usize>(),
                Block::Code { language, marks, .. } => language.len() + size_of_val(marks.as_ref()),
                Block::Quote(quote) => blocks(quote),
                Block::Rule => 0,
                Block::Table(rows) => rows.capacity() * size_of::<Vec<Vec<Span>>>()
                    + rows.iter().map(|row| row.capacity() * size_of::<Vec<Span>>()
                        + row.iter().map(spans).sum::<usize>()).sum::<usize>(),
                Block::Image { url, alt } => url.len() + spans(alt),
                Block::SessionCard { node, id, name } => node.len() + id.len() + name.len(),
            }).sum::<usize>()
        }
        size_of::<Self>() + 2 * size_of::<usize>() + self.text.capacity() + blocks(&self.blocks)
    }


    pub fn parse(source: &str, streaming: bool, files: bool) -> Self {
        let repaired;
        let tail = source.rsplit("\n\n").next().unwrap_or_default();
        // shortcut: mend partial strong spans, extend when other partial markers need display treatment.
        let source = if streaming
            && !tail.contains(char::from(96))
            && tail.matches("**").count() % 2 == 1
            && !tail.ends_with("**")
        {
            repaired = format!("{source}**");
            &repaired
        } else {
            source
        };
        let parser = Parser::new_ext(
            source,
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
        );
        let mut reader = Reader {
            text: String::new(),
            source,
            events: parser.into_offset_iter().peekable(),
            cards: HashSet::new(),
            files,
        };
        let blocks = reader.blocks(None);
        Self {
            text: reader.text,
            blocks,
        }
    }
}

/// A sent message with its chat tags ("[name](/sessions/node/session-id)") as links, if it has any. The rest stays as typed.
pub fn tagged(source: &str) -> Option<Markdown> {
    let (mut text, mut spans, mut rest) = (String::new(), Vec::new(), source);
    let push = |text: &mut String, spans: &mut Vec<Span>, value: &str, link| {
        if value.is_empty() { return; }
        let start = text.len();
        text.push_str(value);
        spans.push(Span { range: start..text.len(), flags: 0, link });
    };
    while let Some(at) = rest.find("](/sessions/") {
        let (before, target) = (&rest[..at], &rest[at + "](/sessions/".len()..]);
        let tag = before.rfind('[').filter(|&open| open + 1 < at && !before[open..].contains(['\n', ']'])).and_then(|open| {
            let (path, _) = target.split_once(')')?;
            let (node, id) = path.split_once('/')?;
            let name = |text: &str, signs: &str| !text.is_empty() && text.chars().all(|char| char.is_ascii_alphanumeric() || signs.contains(char));
            (name(node, "_.:-") && id.strip_prefix("session-").is_some_and(|id| name(id, ""))).then_some((open, node, id, path.len() + 1))
        });
        let Some((open, node, id, length)) = tag else {
            push(&mut text, &mut spans, &rest[..at + 2], None);
            rest = &rest[at + 2..];
            continue;
        };
        push(&mut text, &mut spans, &before[..open], None);
        push(&mut text, &mut spans, &before[open + 1..], Some(Link::Session { node: node.into(), id: id.into() }));
        rest = &target[length..];
    }
    push(&mut text, &mut spans, rest, None);
    link_addresses(&text, &mut spans);
    spans.iter().any(|span| span.link.is_some()).then_some(())?;
    Some(Markdown { text, blocks: vec![Block::Paragraph(spans)] })
}

#[cfg(test)]
#[test]
fn a_sent_message_turns_only_chat_tags_into_links() {
    let sent = tagged("See [Fix *it*](/sessions/peer-1/session-ab12) and [x](/sessions/a/other) now").unwrap();
    assert_eq!(sent.text, "See Fix *it* and [x](/sessions/a/other) now");
    let Block::Paragraph(spans) = &sent.blocks[0] else { unreachable!() };
    let links: Vec<_> = spans.iter().filter(|span| span.link.is_some()).map(|span| &sent.text[span.range.clone()]).collect();
    assert_eq!(links, ["Fix *it*"]);
    assert!(tagged("plain **text**").is_none());
}

struct Reader<'a> {
    text: String,
    source: &'a str,
    events: std::iter::Peekable<pulldown_cmark::OffsetIter<'a>>,
    cards: HashSet<(&'a str, &'a str)>,
    files: bool,
}

impl Reader<'_> {
    fn blocks(&mut self, end: Option<TagEnd>) -> Vec<Block> {
        let mut blocks = Vec::new();
        while let Some((event, range)) = self.events.next() {
            let block = match event {
                Event::End(tag) if Some(tag) == end => break,
                Event::Start(Tag::Paragraph) => {
                    let raw = self.source[range].trim();
                    if !raw.is_empty() && raw.lines().all(|line| session_line(line).is_some()) {
                        while !matches!(
                            self.events.next(),
                            None | Some((Event::End(TagEnd::Paragraph), _))
                        ) {}
                        for (name, node, id) in raw.lines().filter_map(session_line) {
                            if self.cards.insert((node, id)) {
                                blocks.push(Block::SessionCard {
                                    node: node.into(),
                                    id: id.into(),
                                    name: name.into(),
                                });
                            }
                        }
                        continue;
                    }
                    self.block_break();
                    Block::Paragraph(self.spans(TagEnd::Paragraph))
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    self.block_break();
                    Block::Heading(level as u8, self.spans(TagEnd::Heading(level)))
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    Block::Quote(self.blocks(Some(TagEnd::BlockQuote(kind))))
                }
                Event::Start(Tag::List(order)) => {
                    let mut items = Vec::new();
                    while let Some((event, _)) = self.events.next() {
                        match event {
                            Event::Start(Tag::Item) => items.push(self.blocks(Some(TagEnd::Item))),
                            Event::End(TagEnd::List(_)) => break,
                            _ => {}
                        }
                    }
                    Block::List(order, items)
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    self.block_break();
                    let start = self.text.len();
                    self.spans(TagEnd::CodeBlock);
                    let language: Box<str> = match kind {
                        CodeBlockKind::Fenced(language) => language
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .into(),
                        CodeBlockKind::Indented => "".into(),
                    };
                    let marks = crate::highlight::marks(&self.text[start..], &language);
                    Block::Code {
                        language,
                        range: start..self.text.len(),
                        marks,
                    }
                }
                Event::Start(Tag::HtmlBlock) => {
                    self.block_break();
                    Block::Paragraph(self.spans(TagEnd::HtmlBlock))
                }
                Event::Start(Tag::Table(_)) => Block::Table(self.table()),
                Event::Rule => Block::Rule,
                // Tight lists emit inline text directly inside the item.
                event => {
                    if !matches!(blocks.last(), Some(Block::Paragraph(_))) && !matches!(event, Event::End(_)) {
                        self.block_break();
                    }
                    if let Some(Block::Paragraph(spans)) = blocks.last_mut() {
                        self.inline(event, 0, None, spans);
                        continue;
                    }
                    let mut spans = Vec::new();
                    self.inline(event, 0, None, &mut spans);
                    if !spans.is_empty() { blocks.push(Block::Paragraph(spans)); }
                    continue;
                }
            };
            blocks.push(block);
        }
        for block in &mut blocks {
            match block {
                Block::Paragraph(spans) | Block::Heading(_, spans) => link_addresses(&self.text, spans),
                Block::Table(rows) => rows.iter_mut().flatten().for_each(|spans| link_addresses(&self.text, spans)),
                _ => {}
            }
        }
        blocks
    }

    fn block_break(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
    }

    fn table(&mut self) -> Vec<Vec<Vec<Span>>> {
        let mut rows = Vec::new();
        let mut cells = Vec::new();
        while let Some((event, _)) = self.events.next() {
            match event {
                Event::Start(Tag::TableCell) => {
                    if cells.is_empty() { self.block_break(); } else { self.text.push('\t'); }
                    cells.push(self.spans(TagEnd::TableCell));
                }
                Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                    rows.push(std::mem::take(&mut cells))
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        rows
    }

    fn spans(&mut self, end: TagEnd) -> Vec<Span> {
        let mut spans = Vec::new();
        self.inline_until(end, 0, None, &mut spans);
        spans
    }

    fn inline_until(&mut self, end: TagEnd, flags: u8, link: Option<&Link>, spans: &mut Vec<Span>) {
        while let Some((event, _)) = self.events.next() {
            if matches!(event, Event::End(tag) if tag == end) {
                break;
            }
            self.inline(event, flags, link, spans);
        }
    }

    fn inline(&mut self, event: Event<'_>, flags: u8, link: Option<&Link>, spans: &mut Vec<Span>) {
        match event {
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.emit(&text, flags, link, spans)
            }
            Event::Code(text) => self.emit(&text, flags | CODE, link, spans),
            Event::SoftBreak | Event::HardBreak => self.emit("\n", flags, link, spans),
            Event::TaskListMarker(done) => self.emit(if done { "☑ " } else { "☐ " }, flags, link, spans),
            Event::Start(Tag::Link { dest_url, .. }) => {
                let resolved = resolve_link(&dest_url, self.files);
                self.inline_until(TagEnd::Link, flags, resolved.as_ref(), spans);
            }
            // Agent-authored image syntax displays its alt text. Authenticated attachments use the image worker.
            Event::Start(Tag::Image { .. }) => self.inline_until(TagEnd::Image, flags, link, spans),
            Event::Start(tag) => {
                let add = match tag {
                    Tag::Strong => BOLD,
                    Tag::Emphasis => ITALIC,
                    Tag::Strikethrough => STRIKE,
                    _ => 0,
                };
                self.inline_until(tag.to_end(), flags | add, link, spans);
            }
            _ => {}
        }
    }

    fn emit(&mut self, text: &str, flags: u8, link: Option<&Link>, spans: &mut Vec<Span>) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        let end = self.text.len();
        if let Some(last) = spans.last_mut().filter(|last| {
            last.range.end == start && last.flags == flags && last.link.as_ref() == link
        }) {
            last.range.end = end;
        } else {
            spans.push(Span {
                range: start..end,
                flags,
                link: link.cloned(),
            });
        }
    }
}

/// Turns the web addresses written out in `spans` into links.
fn link_addresses(text: &str, spans: &mut Vec<Span>) {
    for mut span in std::mem::take(spans) {
        while span.link.is_none() && span.flags & CODE == 0 {
            let Some((range, link)) = address(text, span.range.clone()) else { break };
            if span.range.start < range.start { spans.push(Span { range: span.range.start..range.start, ..span.clone() }); }
            span.range.start = range.end;
            spans.push(Span { range, flags: span.flags, link: Some(link) });
        }
        if !span.range.is_empty() { spans.push(span); }
    }
}

fn address(text: &str, within: Range<usize>) -> Option<(Range<usize>, Link)> {
    text[within.clone()].match_indices("http").map(|(at, _)| within.start + at).find_map(|start| {
        if text[..start].ends_with(char::is_alphanumeric) { return None; }
        let mut url = text[start..within.end].split(|char: char| char.is_whitespace() || "<>\"`".contains(char)).next()?;
        // The sentence around an address keeps its punctuation, and a bracket the address did not open.
        loop {
            let unopened = [('(', ')'), ('[', ']')].iter().any(|&(open, close)| url.ends_with(close) && url.matches(close).count() > url.matches(open).count());
            let shorter = if unopened { &url[..url.len() - 1] } else { url.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*', '_', '~']) };
            if shorter.len() == url.len() { break; }
            url = shorter;
        }
        resolve_link(url, false).filter(|link| matches!(link, Link::Web(_))).map(|link| (start..start + url.len(), link))
    })
}

#[cfg(test)]
#[test]
fn addresses_written_out_are_links_without_the_punctuation_around_them() {
    let read = |source: &str| {
        let doc = Markdown::parse(source, false, false);
        let mut found = Vec::new();
        fn visit(doc: &Markdown, blocks: &[Block], found: &mut Vec<String>) {
            for block in blocks {
                match block {
                    Block::Paragraph(spans) => found.extend(spans.iter().filter(|span| span.link.is_some()).map(|span| doc.text[span.range.clone()].to_owned())),
                    Block::List(_, items) => items.iter().for_each(|item| visit(doc, item, found)),
                    _ => {}
                }
            }
        }
        visit(&doc, &doc.blocks, &mut found);
        found
    };
    assert_eq!(read("Updated: https://a.test/a/8amz (v16). See (http://b.test/x_(y)_z?q=1&r=2), **https://c.test**."), ["https://a.test/a/8amz", "http://b.test/x_(y)_z?q=1&r=2", "https://c.test"]);
    assert_eq!(read("- one https://a.test/some_long_name.\n- two"), ["https://a.test/some_long_name"]);
    assert_eq!(read("[named](https://a.test) `https://b.test` xhttps://c.test https:// httpd"), ["named"]);
}

fn session_path(path: &str) -> Option<(&str, &str)> {
    let (node, id) = path.strip_prefix("/sessions/")?.split_once('/')?;
    if !crate::conversation::valid_id(node) {
        return None;
    }
    let suffix = id.strip_prefix("session-")?;
    (!suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then_some((node, id))
}

fn session_line(line: &str) -> Option<(&str, &str, &str)> {
    let (name, path) = line
        .trim()
        .strip_prefix('[')?
        .strip_suffix(')')?
        .split_once("](")?;
    if name.is_empty() || name.contains(']') {
        return None;
    }
    let (node, id) = session_path(path)?;
    Some((name, node, id))
}

fn resolve_link(destination: &str, files: bool) -> Option<Link> {
    if let Some((node, id)) = session_path(destination) {
        return Some(Link::Session {
            node: node.into(),
            id: id.into(),
        });
    }
    if let Ok(uri) = destination.parse::<ureq::http::Uri>() {
        if matches!(uri.scheme_str(), Some("http" | "https"))
            && uri.host().is_some()
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
        {
            return Some(Link::Web(destination.into()));
        }
    }
    files.then(|| text_file_path(destination)).flatten().map(Link::TextFile)
}

fn text_file_path(destination: &str) -> Option<Box<str>> {
    let path = destination.split('#').next()?;
    let path = path
        .strip_prefix("file://")
        .filter(|file| file.starts_with('/'))
        .unwrap_or(path);
    let decoded = decoded_path(path).unwrap_or_else(|| path.into());
    let path = decoded
        .strip_prefix('/')
        .filter(|path| drive_path(path))
        .unwrap_or(&decoded);
    valid_text_file(path).then(|| path.into())
}

pub(crate) fn valid_text_file(path: &str) -> bool {
    let absolute = (path.starts_with('/') && !path.starts_with("//")) || drive_path(path);
    absolute && !path.contains(['\0', '\r', '\n']) && !path.contains("//")
        && !path.split(['/', '\\']).any(|part| matches!(part, "." | ".."))
        && path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("txt"))
}

fn drive_path(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

fn decoded_path(path: &str) -> Option<String> {
    let mut parts = path.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        bytes.push(u8::from_str_radix(part.get(..2)?, 16).ok()?);
        bytes.extend_from_slice(part.get(2..)?.as_bytes());
    }
    String::from_utf8(bytes).ok()
}

pub fn strip_agent_text(source: &str) -> String {
    let mut text = String::new();
    let mut chars = source.chars().peekable();
    while let Some(char) = chars.next() {
        match (char, chars.peek().copied()) {
            ('\u{1b}', Some(']')) => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{07}' || (next == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            ('\u{1b}', Some('[')) => {
                chars.next();
                for part in chars.by_ref() {
                    if ('@'..='~').contains(&part) {
                        break;
                    }
                }
            }
            ('<', _) if chars.clone().any(|next| next == '>') => {
                for part in chars.by_ref() {
                    if part == '>' {
                        break;
                    }
                }
            }
            _ => text.push(char),
        }
    }
    text.truncate(text.trim_end().len());
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_fenced_code_reference_and_raw_html_use_native_data() {
        let code = Markdown::parse("\x60\x60\x60go\nfunc main() {}\n\x60\x60\x60", false, false);
        assert!(
            matches!(&code.blocks[0], Block::Code { language, range, .. } if language.as_ref() == "go" && &code.text[range.clone()] == "func main() {}\n")
        );
        let doc = Markdown::parse("<span>raw</span>\n\n![image](https://evil.test/a.png)\n\n[mail](mailto:hi@example.test) [web](https://example.test)", false, false);
        assert!(doc.text.contains("<span>raw</span>"));
        assert!(!doc
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Image { .. })));
        let Block::Paragraph(spans) = doc.blocks.last().unwrap() else {
            panic!()
        };
        assert_eq!(
            spans
                .iter()
                .filter_map(|span| span.link.clone())
                .collect::<Vec<_>>(),
            [Link::Web("https://example.test".into())]
        );
        let ref_link = Markdown::parse(
            "\x60\x60\x60sh\nls\n\x60\x60\x60\n\nsee [docs][d]\n\n[d]: https://example.test",
            false,
            false,
        );
        assert!(
            matches!(&ref_link.blocks[0], Block::Code { language, .. } if language.as_ref() == "sh")
        );
        assert!(
            matches!(&ref_link.blocks[1], Block::Paragraph(spans) if spans.last().unwrap().link == Some(Link::Web("https://example.test".into())))
        );
    }

    #[test]
    fn markdown_text_file_requires_chat_scope_and_safe_path() {
        let raw = "[Full results](/tmp/full%20report.md) [Unsafe](file://host/report.md) [HTML](/tmp/report.html)";
        let doc = Markdown::parse(raw, false, true);
        let Block::Paragraph(spans) = &doc.blocks[0] else {
            panic!()
        };
        assert_eq!(
            spans
                .iter()
                .filter_map(|span| span.link.clone())
                .collect::<Vec<_>>(),
            [Link::TextFile("/tmp/full report.md".into())]
        );
        assert!(doc.text.contains("Unsafe HTML"));
        let doc = Markdown::parse(raw, false, false);
        assert!(
            matches!(&doc.blocks[0], Block::Paragraph(spans) if spans.iter().all(|span| span.link.is_none()))
        );
    }

    #[test]
    fn markdown_streaming_keeps_finished_blocks_stable() {
        let doc = Markdown::parse("Some **bold", true, false);
        assert_eq!(doc.text, "Some bold");
        assert!(
            matches!(&doc.blocks[0], Block::Paragraph(spans) if spans.last().unwrap().flags & BOLD != 0)
        );
        let open_fence = Markdown::parse("Run:\n\n\x60\x60\x60go\nfunc main() {", true, false);
        assert!(
            matches!(&open_fence.blocks[1], Block::Code { language, .. } if language.as_ref() == "go")
        );
        assert!(!open_fence.text.contains("\x60\x60\x60"));
        let table = Markdown::parse("| a | b |\n| - | - |\n| 1 | 2 |", true, false);
        assert!(matches!(&table.blocks[0], Block::Table(rows) if rows.len() == 2));
        assert_eq!(table.text, "a\tb\n1\t2");
        let first = Markdown::parse("# Title\n\nFirst paragraph.\n\nSecond par", true, false);
        let next = Markdown::parse(
            "# Title\n\nFirst paragraph.\n\nSecond paragraph grows",
            true,
            false,
        );
        assert_eq!(&first.blocks[..2], &next.blocks[..2]);
        assert_eq!(next.blocks.len(), 3);
        let first = Markdown::parse(
            "Intro paragraph.\n\n\x60\x60\x60\nlet x = 1\n\x60\x60\x60\n\nTail",
            true,
            false,
        );
        let next = Markdown::parse(
            "Intro paragraph.\n\n\x60\x60\x60\nlet x = 1\n\x60\x60\x60\n\nTail grows",
            true,
            false,
        );
        assert_eq!(&first.blocks[..2], &next.blocks[..2]);
        assert!(matches!(&next.blocks[1], Block::Code { language, .. } if language.is_empty()));
        assert!(next.text.ends_with("Tail grows"));
    }

    #[test]
    fn markdown_strips_terminal_controls_and_identifies_session_cards() {
        assert_eq!(
            strip_agent_text("\u{1b}]52;c;evil\u{07}injected"),
            "injected"
        );
        assert_eq!(strip_agent_text("\u{1b}[1m<b>text</b>\u{1b}[0m "), "text");
        let document = Markdown::parse("[Chat](/sessions/desk/session-123)\n[Again](/sessions/desk/session-123)\n\nOpen [Chat](/sessions/desk/session-123)", false, false);
        assert_eq!(document.blocks.len(), 2);
        assert!(
            matches!(&document.blocks[0], Block::SessionCard { node, id, name } if node.as_ref() == "desk" && id.as_ref() == "session-123" && name.as_ref() == "Chat")
        );
        assert!(
            matches!(&document.blocks[1], Block::Paragraph(spans) if matches!(spans.last().unwrap().link, Some(Link::Session { .. })))
        );
    }
}
