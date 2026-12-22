use std::collections::BTreeMap;

use similar::{ChangeTag, TextDiff};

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
        for change in diff.iter_all_changes() {
            let sign = match change.tag() {
                ChangeTag::Delete => '-',
                ChangeTag::Insert => '+',
                ChangeTag::Equal => continue,
            };
            file.lines.push(DiffLine {
                id: file.lines.len() as u64 + 1,
                text: format!("{sign} {}", change.value().trim_end_matches(['\r', '\n']))
                    .into_boxed_str(),
                turn: block.turn,
                row: block.row,
                number: change.new_index().or(change.old_index()).unwrap_or_default() + 1,
                deleted: sign == '-',
                edit,
            });
        }
    }
    for (file, (add, del)) in files.iter_mut().zip(counts) {
        file.summary = format!("+{add} −{del}").into_boxed_str();
    }
    files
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
