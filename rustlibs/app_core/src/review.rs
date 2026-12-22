use std::collections::BTreeMap;

use similar::{ChangeTag, DiffTag, TextDiff};

pub struct DiffBlock<'a> {
    pub path: &'a str,
    pub before: &'a str,
    pub after: &'a str,
    pub turn: usize,
    pub row: u64,
}

pub struct DiffFile {
    pub id: u64,
    pub path: Box<str>,
    pub name: Box<str>,
    pub folder: Box<str>,
    pub summary: Box<str>,
    pub lines: Vec<DiffLine>,
}

pub struct DiffLine {
    pub id: u64,
    pub text: Box<str>,
    pub turn: usize,
    pub row: u64,
    pub number: usize,
    pub deleted: bool,
    pub edit: usize,
    /// The words that differ from the line it replaced, as byte ranges after the sign.
    pub marks: Vec<(u32, u32)>,
}

// The log records old and new ACP text blocks. Prepare lines on ingest so views only borrow text.
pub fn files(blocks: &[DiffBlock<'_>], project: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut indices = BTreeMap::new();
    let mut counts = Vec::new();
    for block in blocks {
        let path = block.path.trim();
        let path = if path.is_empty() { "change" } else { path };
        let index = *indices.entry(path).or_insert_with(|| {
            let index = files.len();
            let (name, folder) = file_label(path, project);
            files.push(DiffFile {
                id: index as u64 + 1,
                path: path.into(),
                name: name.into(),
                folder: folder.into(),
                summary: "".into(),
                lines: Vec::new(),
            });
            counts.push((0, 0));
            index
        });
        let file = &mut files[index];
        let edit = file.lines.last().filter(|line| line.row == block.row).map_or(0, |line| line.edit + 1);
        let (add, del) = &mut counts[index];
        *add += block.after.lines().count();
        *del += block.before.lines().count();
        let diff = TextDiff::from_lines(block.before, block.after);
        let (old, new) = (diff.old_slices(), diff.new_slices());
        let mut push = |sign: char, line: &str, number: usize, marks: Vec<(u32, u32)>| file.lines.push(DiffLine {
            id: file.lines.len() as u64 + 1,
            text: format!("{sign} {}", content(line)).into_boxed_str(),
            turn: block.turn,
            row: block.row,
            number,
            deleted: sign == '-',
            edit,
            marks,
        });
        for op in diff.ops().iter().filter(|op| op.tag() != DiffTag::Equal) {
            let (was, is) = (&old[op.old_range()], &new[op.new_range()]);
            // A replaced line stands right over the one that took its place.
            for i in 0..was.len().max(is.len()) {
                let [del, add] = match (was.get(i), is.get(i)) {
                    (Some(was), Some(is)) => marks(content(was), content(is)),
                    _ => Default::default(),
                };
                if let Some(line) = was.get(i) { push('-', line, op.old_range().start + i + 1, del); }
                if let Some(line) = is.get(i) { push('+', line, op.new_range().start + i + 1, add); }
            }
        }
    }
    for (file, (add, del)) in files.iter_mut().zip(counts) {
        file.summary = format!("+{add} −{del}").into_boxed_str();
    }
    files
}

fn content(line: &str) -> &str { line.trim_end_matches(['\r', '\n']) }

// The byte ranges of the words only one of the two lines has.
fn marks(old: &str, new: &str) -> [Vec<(u32, u32)>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    if old.len() + new.len() > 8192 { return out; }
    let (was, is) = (words(old), words(new));
    let mut at = [0; 2];
    for change in TextDiff::from_slices(&was, &is).iter_all_changes() {
        let len = change.value().len() as u32;
        for (side, other) in [ChangeTag::Insert, ChangeTag::Delete].into_iter().enumerate() {
            if change.tag() == other { continue; }
            if change.tag() != ChangeTag::Equal {
                match out[side].last_mut() {
                    Some((_, end)) if *end == at[side] => *end += len,
                    _ => out[side].push((at[side], at[side] + len)),
                }
            }
            at[side] += len;
        }
    }
    out
}

// Words, runs of spaces, and every other character by itself.
fn words(line: &str) -> Vec<&str> {
    let kind = |c: char| if c.is_alphanumeric() || c == '_' { 0 } else if c.is_whitespace() { 1 } else { 2 };
    let mut out = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (at, c) in line.char_indices() {
        let next = kind(c);
        if last.is_some_and(|last| last != next || next == 2) {
            out.push(&line[start..at]);
            start = at;
        }
        last = Some(next);
    }
    if start < line.len() { out.push(&line[start..]); }
    out
}

fn file_label<'a>(path: &'a str, project: &str) -> (&'a str, &'a str) {
    let relative = path
        .strip_prefix(project.trim_end_matches('/'))
        .and_then(|path| path.strip_prefix('/'))
        .unwrap_or(path);
    relative
        .rsplit_once('/')
        .map_or((relative, ""), |(folder, name)| (name, folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_count_block_lines_and_preserve_turns_and_edit_ids() {
        let of = |row, turn, path, before, after| DiffBlock {
            row,
            turn,
            path,
            before,
            after,
        };
        let blocks = [
            of(1, 1, "a.go", "", "x\n"),
            of(3, 2, "a.go", "x\n", "x\ny\n"),
            of(4, 2, "b.go", "old\n", "new\nnext\n"),
        ];
        let grouped = files(&blocks, "");
        assert_eq!(grouped[0].summary.as_ref(), "+3 −1");
        assert_eq!(
            grouped[0]
                .lines
                .iter()
                .map(|line| (line.turn, line.row))
                .collect::<Vec<_>>(),
            [(1, 1), (2, 3)]
        );
        assert_eq!(grouped[1].summary.as_ref(), "+2 −1");
        assert_eq!(grouped[1].lines[0].text.as_ref(), "- old");
        assert_eq!(grouped[1].lines[2].text.as_ref(), "+ next");
        assert_eq!(files(&blocks[..1], "").len(), 1);
    }

    #[test]
    fn a_replaced_line_stands_over_its_new_one_with_the_changed_words_marked() {
        let edited = files(&[DiffBlock { path: "a.go", before: "x\nlet a = 1;\nlet b = 2;\n", after: "x\nlet a = 10;\nlet é = 2;\n", turn: 1, row: 1 }], "");
        let shown: Vec<_> = edited[0].lines.iter().map(|line| (line.text.as_ref(), line.number, line.marks.as_slice())).collect();
        assert_eq!(shown, [
            ("- let a = 1;", 2, &[(8, 9)][..]), ("+ let a = 10;", 2, &[(8, 10)][..]),
            ("- let b = 2;", 3, &[(4, 5)][..]), ("+ let é = 2;", 3, &[(4, 6)][..]),
        ]);
    }

    #[test]
    fn file_labels_use_the_project_relative_folder_only_inside_the_project() {
        assert_eq!(
            file_label("/home/u/p/internal/mcp_bridge.go", "/home/u/p/"),
            ("mcp_bridge.go", "internal")
        );
        assert_eq!(file_label("/home/u/p/go.mod", "/home/u/p"), ("go.mod", ""));
        assert_eq!(file_label("/etc/hosts", "/home/u/p"), ("hosts", "/etc"));
        assert_eq!(file_label("README.md", ""), ("README.md", ""));
    }
}
