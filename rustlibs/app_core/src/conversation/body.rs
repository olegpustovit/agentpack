//! What an opened tool shows, worked out once from its text: toned output or marked code, tables of an MCP result, and changed
//! lines. The rules mirror the web's tool-output.tsx and tool-diff.tsx.
use super::tools::Edit;
use crate::highlight::{self, Mark, DELETED, ITALIC, QUIET};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use similar::{capture_diff_slices, Algorithm, DiffOp};
use std::ops::Range;

/// Words that changed within a changed line.
pub const CHANGED: u8 = 16;
/// Lines shown before "Show all".
const PREVIEW_LINES: usize = 400;
const HIGHLIGHT_LIMIT: usize = 200_000;
const MAX_DIFF_LINES: usize = 400;

#[derive(Debug, Default)]
pub struct Output {
    pub text: String,
    pub marks: Box<[Mark]>,
    /// The line numbers of the text, right aligned, a line each.
    pub numbers: Option<String>,
    /// Code keeps its lines and scrolls sideways; plain output wraps.
    pub code: bool,
    pub lines: usize,
    /// Where the lines shown at first end, in the text and in the numbers.
    pub preview: [usize; 2],
}

// "   12→code" (Claude Read) and "    12\tcode" (cat -n): the number moves to a gutter.
fn numbered(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let rest = line.trim_start_matches(|char: char| char.is_ascii_digit());
    let number = &line[..line.len() - rest.len()];
    (!number.is_empty()).then_some(())?;
    Some((number, rest.strip_prefix('→').or_else(|| rest.strip_prefix('\t'))?))
}

fn has_word(line: &str, words: &[&str]) -> bool {
    let inner = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    words.iter().any(|word| line.match_indices(word).any(|(at, _)| {
        !line[..at].bytes().next_back().is_some_and(inner) && !line[at + word.len()..].bytes().next().is_some_and(inner)
    }))
}

fn tone(line: &str) -> u8 {
    let note = line.trim();
    if note.len() > 2 && note.starts_with('[') && note.find(']') == Some(note.len() - 1) { return QUIET | ITALIC; }
    let starts = |word: &str| line.strip_prefix(word).is_some_and(|rest| !rest.starts_with(|char: char| char.is_ascii_alphanumeric() || char == '_'));
    let passed = line.match_indices(" passed").any(|(at, word)| line[..at].ends_with(|char: char| char.is_ascii_digit())
        && !line[at + word.len()..].starts_with(|char: char| char.is_ascii_alphanumeric() || char == '_'));
    if starts("ok") || starts("PASS") || line.starts_with("--- PASS") || line.contains('✓') || passed { return QUIET; }
    let lower = line.to_ascii_lowercase();
    let error = has_word(&lower, &["error", "errors", "failed", "failure", "fatal", "panic", "exception", "traceback", "denied"]);
    if error || line.contains(['✘', '✗']) || lower.starts_with("--- fail") || (lower.starts_with("fail") && has_word(&lower[..lower.len().min(5)], &["fail"])) { return DELETED; }
    0
}

fn is_diff(text: &str) -> bool {
    let hunk = |line: &str| {
        let number = |text: &str, sign: char| text.strip_prefix(sign).is_some_and(|rest| rest.starts_with(|char: char| char.is_ascii_digit()));
        line.strip_prefix("@@ ").and_then(|rest| rest.split_once(' ')).is_some_and(|(old, new)| number(old, '-') && number(new, '+'))
    };
    let header = |sign: &str| text.lines().any(|line| line.strip_prefix(sign).is_some_and(|rest| rest.starts_with(|char: char| !char.is_whitespace())));
    text.lines().any(|line| line.starts_with("diff --git ") || hunk(line)) || (header("--- ") && header("+++ "))
}

fn json_like(text: &str) -> bool { text.trim_start().starts_with(['[', '{']) && text.len() < HIGHLIGHT_LIMIT }

impl Output {
    pub fn new(text: &str, path: Option<&str>) -> Self {
        let mut sample = 0;
        let matching = text.split('\n').filter(|line| !line.trim().is_empty()).take(20).inspect(|_| sample += 1).filter(|line| numbered(line).is_some()).count();
        let gutter = matching > 0 && matching * 5 >= sample * 4;
        let mut output = Self { lines: text.split('\n').count(), ..Self::default() };
        if gutter {
            let width = text.split('\n').filter_map(numbered).map(|(number, _)| number.len()).max().unwrap_or_default();
            let mut numbers = String::new();
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 { output.text.push('\n'); numbers.push('\n'); }
                let (number, code) = numbered(line).unwrap_or(("", line));
                output.text.push_str(code);
                numbers.push_str(&format!("{number:>width$}"));
            }
            output.numbers = Some(numbers);
        } else {
            output.text = text.into();
        }
        let cut = |text: &str| text.match_indices('\n').nth(PREVIEW_LINES - 1).map_or(text.len(), |(at, _)| at);
        output.preview = [cut(&output.text), output.numbers.as_deref().map_or(0, cut)];
        let language = path.and_then(highlight::for_path).or_else(|| is_diff(&output.text).then_some("diff"))
            .or_else(|| (json_like(&output.text) && serde_json::from_str::<serde::de::IgnoredAny>(&output.text).is_ok()).then_some("json"));
        output.code = language.is_some() || gutter;
        output.marks = match language {
            Some(language) => highlight::marks(&output.text, language),
            None if gutter => Box::default(),
            None => {
                let mut start = 0;
                output.text.split('\n').filter_map(|line| {
                    let range = start as u32..(start + line.len()) as u32;
                    start += line.len() + 1;
                    Some(Mark { range, style: tone(line) }).filter(|mark| mark.style != 0 && !mark.range.is_empty())
                }).collect()
            }
        };
        output
    }
}

/// A script's source, or a command of several lines, which wraps.
pub fn source(text: &str, language: &str) -> Output {
    let mut output = Output::new("", None);
    output.text = text.into();
    output.lines = text.split('\n').count();
    output.preview[0] = text.len();
    output.marks = highlight::marks(text, language);
    output
}

/// One table of a result. Without a header its first column holds the names.
#[derive(Debug, Default, PartialEq)]
pub struct Table {
    pub title: Option<Box<str>>,
    pub header: bool,
    pub rows: Vec<Vec<Box<str>>>,
}

// JSON with its fields in the order they were written.
enum Json { Object(Vec<(String, Json)>), Array(Vec<Json>), Text(String), Other(serde_json::Value) }

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Json;
            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { out.write_str("JSON") }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Json, M::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? { fields.push(field); }
                Ok(Json::Object(fields))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Json, S::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? { items.push(item); }
                Ok(Json::Array(items))
            }
            fn visit_str<E>(self, text: &str) -> Result<Json, E> { Ok(Json::Text(text.into())) }
            fn visit_bool<E>(self, value: bool) -> Result<Json, E> { Ok(Json::Other(value.into())) }
            fn visit_i64<E>(self, value: i64) -> Result<Json, E> { Ok(Json::Other(value.into())) }
            fn visit_u64<E>(self, value: u64) -> Result<Json, E> { Ok(Json::Other(value.into())) }
            fn visit_f64<E>(self, value: f64) -> Result<Json, E> { Ok(Json::Other(value.into())) }
            fn visit_unit<E>(self) -> Result<Json, E> { Ok(Json::Other(serde_json::Value::Null)) }
        }
        decoder.deserialize_any(Reader)
    }
}

impl Json {
    fn write(&self, out: &mut String) {
        let string = |text: &str| serde_json::Value::from(text).to_string();
        match self {
            Self::Text(text) => out.push_str(&string(text)),
            Self::Other(value) => out.push_str(&value.to_string()),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() { if i > 0 { out.push(','); } item.write(out); }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() { if i > 0 { out.push(','); } out.push_str(&string(key)); out.push(':'); value.write(out); }
                out.push('}');
            }
        }
    }

    fn cell(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Other(serde_json::Value::Null) => String::new(),
            _ => { let mut out = String::new(); self.write(&mut out); out }
        }
    }
}

fn table(items: &[Json], title: Option<&str>) -> Table {
    let mut columns: Vec<&str> = Vec::new();
    for item in items {
        let Json::Object(fields) = item else { return Table { title: title.map(Into::into), header: false, rows: items.iter().map(|item| vec![item.cell().into()]).collect() } };
        for (key, _) in fields { if !columns.contains(&key.as_str()) { columns.push(key); } }
    }
    let mut rows = vec![columns.iter().map(|column| (*column).into()).collect::<Vec<_>>()];
    rows.extend(items.iter().map(|item| columns.iter().map(|column| match item {
        Json::Object(fields) => fields.iter().find(|(key, _)| key == column).map(|(_, value)| value.cell()).unwrap_or_default().into(),
        _ => Box::default(),
    }).collect()));
    Table { title: title.map(Into::into), header: true, rows }
}

/// An MCP result as tables: lists of records become rows, other fields one table of names and values. Empty for any other text.
pub fn tables(text: &str) -> Vec<Table> {
    if !json_like(text) { return Vec::new(); }
    match serde_json::from_str(text) {
        Ok(Json::Array(items)) if !items.is_empty() => vec![table(&items, None)],
        Ok(Json::Object(object)) => {
            let (mut fields, mut lists) = (Vec::new(), Vec::new());
            for (key, field) in &object {
                match field {
                    Json::Array(items) if items.iter().any(|item| matches!(item, Json::Object(_))) => lists.push(table(items, Some(key))),
                    Json::Array(items) => fields.push(vec![key.as_str().into(), items.iter().map(Json::cell).collect::<Vec<_>>().join(", ").into()]),
                    Json::Object(inner) => fields.extend(inner.iter().map(|(name, value)| vec![format!("{key}.{name}").into(), value.cell().into()])),
                    _ => fields.push(vec![key.as_str().into(), field.cell().into()]),
                }
            }
            if !fields.is_empty() { lists.insert(0, Table { rows: fields, ..Table::default() }); }
            lists
        }
        _ => Vec::new(),
    }
}

/// The changed lines of one file.
#[derive(Debug, Default)]
pub struct Diff {
    pub path: Box<str>,
    pub lines: Vec<Line>,
    pub cut: bool,
}

#[derive(Debug)]
pub struct Line {
    pub added: bool,
    pub number: u32,
    pub text: Box<str>,
    pub marks: Box<[Mark]>,
}

// Words, runs of space and single signs, as a word diff compares them.
fn words(line: &str) -> Vec<&str> {
    let class = |char: char| if char.is_alphanumeric() || char == '_' { 1 } else if char.is_whitespace() { 2 } else { 3 };
    let mut out = Vec::new();
    let (mut start, mut last) = (0, 0);
    for (at, char) in line.char_indices() {
        let next = class(char);
        if at > 0 && (next != last || next == 3) { out.push(&line[start..at]); start = at; }
        last = next;
    }
    if start < line.len() { out.push(&line[start..]); }
    out
}

// The bytes of each line that its counterpart does not have.
fn changed(old: &str, new: &str) -> [Vec<Range<u32>>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    if old.len() + new.len() > 8192 { return out; }
    let sides = [words(old), words(new)];
    let start = |side: usize, word: usize| sides[side][..word].iter().map(|word| word.len() as u32).sum::<u32>();
    let mut from = [0; 2];
    let ends = (sides[0].len(), sides[1].len(), 0);
    for (old, new, len) in kept(&sides[0], &sides[1]).into_iter().chain([ends]) {
        for (side, to) in [old, new].into_iter().enumerate() {
            if from[side] < to { out[side].push(start(side, from[side])..start(side, to)); }
            from[side] = to + len;
        }
    }
    out
}

// The runs both sides have, as (old, new, length). Many shortest edits are equally short: this takes the one the web's "diff"
// package takes, which another implementation of the same search need not.
fn kept(old: &[&str], new: &[&str]) -> Vec<(usize, usize, usize)> {
    // How far a path got in "old", and its last run, which names the run before it.
    type Path = (isize, Option<usize>);
    let (olds, news) = (old.len() as isize, new.len() as isize);
    let mut runs: Vec<(usize, usize, usize, Option<usize>)> = Vec::new();
    let mut follow = |(at, last): Path, diagonal: isize| -> (Path, isize) {
        let from = at + 1;
        let len = old[from as usize..].iter().zip(&new[(from - diagonal) as usize..]).take_while(|(a, b)| a == b).count();
        if len == 0 { return ((at, last), at - diagonal); }
        runs.push((from as usize, (from - diagonal) as usize, len, last));
        ((at + len as isize, Some(runs.len() - 1)), at - diagonal + len as isize)
    };
    let (first, at) = follow((-1, None), 0);
    let mut end = (first.0 + 1 >= olds && at + 1 >= news).then_some(first);
    let offset = olds + news + 1;
    let mut best: Vec<Option<Path>> = vec![None; 2 * offset as usize + 1];
    best[offset as usize] = Some(first);
    let (mut low, mut high) = (isize::MIN, isize::MAX);
    let mut edits = 1;
    'search: while end.is_none() && edits < offset {
        let mut diagonal = low.max(-edits);
        while diagonal <= high.min(edits) {
            let at = (diagonal + offset) as usize;
            let (remove, add) = (best[at - 1].take(), best[at + 1]);
            let add = add.filter(|path| (0..news).contains(&(path.0 - diagonal)));
            let remove = remove.filter(|path| path.0 + 1 < olds);
            best[at] = match (remove, add) {
                (None, None) => None,
                (Some(remove), add) if add.is_none_or(|add| remove.0 >= add.0) => Some((remove.0 + 1, remove.1)),
                (_, add) => add,
            };
            if let Some(path) = best[at] {
                let (path, new_at) = follow(path, diagonal);
                if path.0 + 1 >= olds && new_at + 1 >= news { end = Some(path); break 'search; }
                best[at] = Some(path);
                if path.0 + 1 >= olds { high = high.min(diagonal - 1); }
                if new_at + 1 >= news { low = low.max(diagonal + 1); }
            }
            diagonal += 2;
        }
        edits += 1;
    }
    let mut out = Vec::new();
    let mut at = end.and_then(|path| path.1);
    while let Some(run) = at { let (old, new, len, before) = runs[run]; out.push((old, new, len)); at = before; }
    out.reverse();
    out
}

// Marks of the code and of the changed words as one list without overlaps.
fn overlay(marks: &[Mark], changed: &[Range<u32>]) -> Box<[Mark]> {
    let mut edges: Vec<u32> = marks.iter().map(|mark| &mark.range).chain(changed).flat_map(|range| [range.start, range.end]).collect();
    edges.sort_unstable();
    edges.dedup();
    edges.windows(2).filter_map(|edge| {
        let style = marks.iter().find(|mark| mark.range.contains(&edge[0])).map_or(0, |mark| mark.style)
            | if changed.iter().any(|range| range.contains(&edge[0])) { CHANGED } else { 0 };
        (style != 0).then(|| Mark { range: edge[0]..edge[1], style })
    }).collect()
}

fn line_marks(lines: &[&str], language: Option<&str>) -> Vec<Vec<Mark>> {
    let mut out = vec![Vec::new(); lines.len()];
    let Some(language) = language else { return out };
    let text = lines.join("\n");
    let mut start = 0u32;
    let ranges: Vec<_> = lines.iter().map(|line| { let range = start..start + line.len() as u32; start = range.end + 1; range }).collect();
    let mut first = 0;
    for mark in highlight::marks(&text, language) {
        while ranges.get(first).is_some_and(|line| line.end <= mark.range.start) { first += 1; }
        for (line, out) in ranges[first..].iter().zip(&mut out[first..]).take_while(|(line, _)| line.start < mark.range.end) {
            let range = mark.range.start.max(line.start) - line.start..mark.range.end.min(line.end) - line.start;
            if range.start < range.end { out.push(Mark { range, style: mark.style }); }
        }
    }
    out
}

impl Diff {
    pub fn new(edit: &Edit) -> Self { Self::of(&edit.path, &edit.old, &edit.new, MAX_DIFF_LINES) }

    /// At most "limit" changed lines.
    pub fn of(path: &str, old: &str, new: &str, limit: usize) -> Self {
        let split = |text: &'_ str| -> Vec<String> { text.split_inclusive('\n').map(Into::into).collect() };
        let sides = [split(old), split(new)];
        let language = path.rsplit_once('.').and_then(|(_, extension)| match extension.to_ascii_lowercase().as_str() {
            "go" => Some("go"),
            "ts" | "tsx" | "js" | "jsx" => Some("typescript"),
            "sh" | "bash" => Some("bash"),
            "json" => Some("json"),
            _ => None,
        });
        let mut diff = Self { path: path.into(), ..Self::default() };
        let mut numbers = [1, 1];
        for op in capture_diff_slices(Algorithm::Myers, &sides[0], &sides[1]) {
            if matches!(op, DiffOp::Equal { .. }) { continue; }
            let part = |side: usize, range: Range<usize>| -> Vec<&str> {
                sides[side][range].iter().take(limit).map(|line| line.trim_end_matches('\n')).collect()
            };
            let lines = [part(0, op.old_range()), part(1, op.new_range())];
            let code = [line_marks(&lines[0], language), line_marks(&lines[1], language)];
            for i in 0..lines[0].len().max(lines[1].len()) {
                let words = match (lines[0].get(i), lines[1].get(i)) { (Some(old), Some(new)) => changed(old, new), _ => Default::default() };
                for side in 0..2 {
                    let Some(text) = lines[side].get(i) else { continue };
                    if diff.lines.len() >= limit { diff.cut = true; return diff; }
                    diff.lines.push(Line { added: side == 1, number: numbers[side], text: (*text).into(), marks: overlay(&code[side][i], &words[side]) });
                    numbers[side] += 1;
                }
            }
        }
        diff.cut = diff.lines.len() >= limit;
        diff
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_reads_as_code_numbered_code_or_toned_lines() {
        let read = Output::new("   9→fn a() {}\n  10→let b = 1;", Some("/p/a.rs"));
        assert_eq!((read.text.as_str(), read.numbers.as_deref()), ("fn a() {}\nlet b = 1;", Some(" 9\n10")));
        assert!(read.code && read.marks.iter().any(|mark| mark.style & crate::markdown::BOLD != 0));
        let shell = Output::new("running\nerror: no\n12 passed\n[note]\nerrorless", None);
        assert!(!shell.code && shell.numbers.is_none());
        assert_eq!(shell.marks.iter().map(|mark| (&shell.text[mark.range.start as usize..mark.range.end as usize], mark.style)).collect::<Vec<_>>(),
            [("error: no", DELETED), ("12 passed", QUIET), ("[note]", QUIET | ITALIC)]);
        assert!(Output::new("--- FAIL: TestX", None).marks[0].style == DELETED && !Output::new("--- FAIL: TestX", None).code);
        assert!(Output::new("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b", None).code);
        let long = Output::new(&"line\n".repeat(500), None);
        assert_eq!((long.lines, long.preview[0]), (501, 400 * 5 - 1));
    }

    #[test]
    fn a_result_becomes_tables_in_its_own_order() {
        let cells = |row: &Vec<Box<str>>| row.iter().map(|cell| cell.to_string()).collect::<Vec<_>>();
        let out = tables(r#"{"zeta":1,"alpha":{"b":true,"a":null},"tags":["x","y"],"rows":[{"n":"one","id":1},{"id":2,"extra":[1]}]}"#);
        assert_eq!(out[0].rows.iter().map(cells).collect::<Vec<_>>(), [["zeta", "1"], ["alpha.b", "true"], ["alpha.a", ""], ["tags", "x, y"]]);
        assert_eq!((out[1].title.as_deref(), out[1].header), (Some("rows"), true));
        assert_eq!(out[1].rows.iter().map(cells).collect::<Vec<_>>(), [["n", "id", "extra"], ["one", "1", ""], ["", "2", "[1]"]]);
        assert!(tables("plain").is_empty() && tables("[]").is_empty());
    }

    #[test]
    fn a_diff_pairs_lines_and_marks_their_changed_words() {
        let diff = Diff::new(&Edit { path: "a.txt".into(), old: "same\nlet a = 1;\ngone\n".into(), new: "same\nlet b = 1;\n".into() });
        let lines: Vec<_> = diff.lines.iter().map(|line| (line.added, line.number, line.text.as_ref())).collect();
        assert_eq!(lines, [(false, 1, "let a = 1;"), (true, 1, "let b = 1;"), (false, 2, "gone")]);
        assert_eq!(diff.lines[0].marks.as_ref(), [Mark { range: 4..5, style: CHANGED }]);
        assert!(!diff.cut);
    }

    #[test]
    fn of_equally_short_edits_the_webs_is_marked() {
        let (old, new) = ("let conn = dial(ctx, record, 0)?;", "let since = record.last_offset.load();");
        let shown = |line: &str, ranges: &[Range<u32>]| ranges.iter().map(|range| line[range.start as usize..range.end as usize].to_owned()).collect::<Vec<_>>();
        let [del, add] = changed(old, new);
        assert_eq!(shown(old, &del), ["conn", "dial(ctx, ", ", 0", "?"]);
        assert_eq!(shown(new, &add), ["since", ".last_offset.load("]);
        assert_eq!(changed("a", "b"), [vec![0..1], vec![0..1]]);
        assert_eq!(changed("same", "same"), [vec![], vec![]]);
    }
}
