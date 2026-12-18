use super::*;

#[derive(Deserialize, serde::Serialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(in crate::gateway) struct FileOp {
    op: String,
    path: String,
    content: String,
    old: String,
    new: String,
    replace_all: bool,
    offset: i64,
    limit: i64,
    patch: String,
}

struct Change {
    path: PathBuf,
    old: String,
    new: Option<String>,
}

const READ_LIMIT: usize = 256 << 10;
const EDIT_LIMIT: u64 = 4 << 20;

impl FileOp {
    pub(super) fn title(&self) -> String {
        if self.op == "patch" {
            "apply_patch".into()
        } else {
            format!("{} {}", self.op, self.path)
        }
    }

    pub(super) fn mutates(&self) -> bool {
        self.op != "read"
    }

    fn hook(&self, dir: &Path) -> (&str, Value) {
        let path = if self.path.is_empty() {
            PathBuf::new()
        } else {
            absolute(dir, &self.path)
        };
        match self.op.as_str() {
            "read" => (
                "Read",
                json!({"file_path":path,"offset":self.offset,"limit":self.limit}),
            ),
            "write" => ("Write", json!({"file_path":path,"content":self.content})),
            "edit" => (
                "Edit",
                json!({"file_path":path,"old_string":self.old,"new_string":self.new,"replace_all":self.replace_all}),
            ),
            _ => ("apply_patch", json!({"patch":self.patch})),
        }
    }

    pub(in crate::gateway) fn pre(
        &self,
        dir: &Path,
        hooks: &Path,
        target: &str,
        session: &str,
    ) -> Result<()> {
        let (tool, input) = self.hook(dir);
        crate::launch::hook::code_command(
            hooks,
            target,
            "PreToolUse",
            dir,
            session,
            (tool, input),
            None,
        )?;
        Ok(())
    }

    pub(in crate::gateway) fn run(
        &self,
        dir: &Path,
        hooks: Option<&Path>,
        target: &str,
        session: &str,
    ) -> Result<(Value, Vec<Value>)> {
        let (text, changes) = self.plan(dir)?;
        for change in &changes {
            if let Some(new) = &change.new {
                if let Some(parent) = change.path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut options = fs::OpenOptions::new();
                options.create(true).write(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o644).custom_flags(nix::libc::O_NONBLOCK);
                }
                use std::io::Write;
                let mut file = options.open(&change.path)?;
                if !file.metadata()?.is_file() {
                    return Err("not a regular file".into());
                }
                file.set_len(0)?;
                file.write_all(new.as_bytes())?;
            } else {
                fs::remove_file(&change.path)?;
            }
        }
        if let Some(hooks) = hooks {
            if self.op == "patch" {
                for change in &changes {
                    if let Some(new) = change.new.as_ref().filter(|s| !s.is_empty()) {
                        let _ = crate::launch::hook::code_command(
                            hooks,
                            target,
                            "PostToolUse",
                            dir,
                            session,
                            ("Write", json!({"file_path":change.path,"content":new})),
                            Some(&json!({"filePath":change.path})),
                        );
                    }
                }
            } else {
                let (tool, input) = self.hook(dir);
                let response = json!({"filePath":input["file_path"],"output":text});
                let _ = crate::launch::hook::code_command(
                    hooks,
                    target,
                    "PostToolUse",
                    dir,
                    session,
                    (tool, input),
                    Some(&response),
                );
            }
        }
        // shortcut: skip oversized diffs, the worker log has a separate byte ceiling.
        let diffs = changes
            .into_iter()
            .scan(64 << 10, |remaining, change| {
                let new = change.new.unwrap_or_default();
                let size = change.old.len() + new.len();
                if size > *remaining {
                    return None;
                }
                *remaining -= size;
                Some(json!({"type":"diff","path":change.path,"oldText": change.old, "newText":new}))
            })
            .collect();
        Ok((
            json!({"exit_code":0,"stdout":text,"stderr":"","output":"","truncated":false}),
            diffs,
        ))
    }

    fn plan(&self, dir: &Path) -> Result<(String, Vec<Change>)> {
        if self.op == "patch" {
            return patch(dir, &self.patch);
        }
        if self.path.trim().is_empty() {
            return Err(format!("{} needs a path", self.op).into());
        }
        let path = absolute(dir, &self.path);
        let (text, old, new) = match self.op.as_str() {
            "read" => return Ok((self.read(&path)?, Vec::new())),
            "write" => {
                let old = match old_text(&path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                    result => result?,
                };
                (format!("wrote {}", self.path), old, self.content.clone())
            }
            "edit" => {
                if self.old.is_empty() || self.old == self.new {
                    return Err("edit needs old and a different new".into());
                }
                let old = old_text(&path)?;
                let count = old.matches(&self.old).count();
                if count == 0 {
                    return Err(format!("old was not found in {}", self.path).into());
                }
                if count > 1 && !self.replace_all {
                    return Err(format!("old occurs {count} times in {}; add context to make it unique, or pass replace_all",self.path).into());
                }
                let new = old.replace(&self.old, &self.new);
                (format!("edited {} ({count} replaced)", self.path), old, new)
            }
            op => return Err(format!("unknown file operation {op:?}").into()),
        };
        Ok((
            text,
            vec![Change {
                path,
                old,
                new: Some(new),
            }],
        ))
    }

    fn read(&self, path: &Path) -> Result<String> {
        use std::io::{BufRead, BufReader};
        let mut reader = BufReader::new(open_regular(path)?);
        let start = self.offset.saturating_sub(1).max(0) as u64;
        for _ in 0..start {
            if reader.skip_until(b'\n')? == 0 {
                break;
            }
        }
        let (mut length, mut line) = (0usize, 0i64);
        let mut bytes = Vec::new();
        while self.limit <= 0 || line < self.limit {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                break;
            }
            let end = buf.iter().position(|&b| b == b'\n');
            let n = end.map_or(buf.len(), |i| i + 1);
            length += n;
            let keep = n.min(READ_LIMIT.saturating_sub(bytes.len()));
            bytes.extend_from_slice(&buf[..keep]);
            reader.consume(n);
            if end.is_some() {
                line += 1;
            }
        }
        if length > READ_LIMIT {
            return Err(format!(
                "{} is {length} bytes; read it in parts with offset and limit (lines)",
                self.path
            )
            .into());
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn absolute(dir: &Path, path: &str) -> PathBuf {
    crate::gateway::sessions::paths::clean(&dir.join(path).to_string_lossy()).into()
}

fn open_regular(path: &Path) -> io::Result<fs::File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn old_text(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    open_regular(path)?
        .take(EDIT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    // shortcut: bound read-before-write memory until diffs can be streamed.
    if bytes.len() as u64 > EDIT_LIMIT {
        return Err(io::Error::other("file exceeds 4 MiB"));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn patch(dir: &Path, patch: &str) -> Result<(String, Vec<Change>)> {
    let normalized = patch.trim().replace("\r\n", "\n");
    let lines: Vec<_> = normalized.split('\n').collect();
    let [first, body @ .., last] = lines.as_slice() else {
        return Err("a patch starts with *** Begin Patch and ends with *** End Patch".into());
    };
    if first.trim() != "*** Begin Patch" || last.trim() != "*** End Patch" {
        return Err("a patch starts with *** Begin Patch and ends with *** End Patch".into());
    }
    let mut lines = body.iter().copied().peekable();
    let (mut changes, mut summary) = (Vec::new(), Vec::new());
    let mut budget = 2 * EDIT_LIMIT as usize;
    while let Some(header) = lines.next() {
        let before = changes.len();
        if let Some(name) = header.strip_prefix("*** Add File: ") {
            let path = absolute(dir, name.trim());
            let mut new = String::new();
            while lines.peek().is_some_and(|s| !s.starts_with("*** ")) {
                let line = lines.next().unwrap();
                new.push_str(
                    line.strip_prefix('+')
                        .ok_or_else(|| format!("Add File {name}: every line starts with +"))?,
                );
                new.push('\n');
            }
            if new.is_empty() {
                new.push('\n');
            }
            changes.push(Change {
                path,
                old: String::new(),
                new: Some(new),
            });
            summary.push(format!("A {name}"));
        } else if let Some(name) = header.strip_prefix("*** Delete File: ") {
            let path = absolute(dir, name.trim());
            let old = old_text(&path)?;
            changes.push(Change {
                path,
                old,
                new: None,
            });
            summary.push(format!("D {name}"));
        } else if let Some(name) = header.strip_prefix("*** Update File: ") {
            let path = absolute(dir, name.trim());
            let old = old_text(&path)?;
            let target = match lines.peek().and_then(|l| l.strip_prefix("*** Move to: ")) {
                Some(moved) => {
                    lines.next();
                    moved
                }
                None => name,
            };
            let mut file: Vec<_> = old.split('\n').collect();
            let mut cursor = 0;
            while lines
                .peek()
                .is_some_and(|l| !l.starts_with("*** ") || *l == "*** End of File")
            {
                if lines.peek() == Some(&"*** End of File") {
                    lines.next();
                    continue;
                }
                if let Some(anchor) = lines.peek().and_then(|line| line.strip_prefix("@@")) {
                    lines.next();
                    let anchor = anchor.trim();
                    if !anchor.is_empty() {
                        cursor = find(&file, &[anchor], cursor)
                            .ok_or_else(|| format!("Update File {name}: no line {anchor:?}"))?
                            + 1;
                    }
                }
                let (mut want, mut new) = (Vec::new(), Vec::new());
                while lines
                    .peek()
                    .is_some_and(|l| !l.starts_with("@@") && !l.starts_with("*** "))
                {
                    let line = lines.next().unwrap();
                    match line.as_bytes().first() {
                        Some(b' ') => { want.push(&line[1..]); new.push(&line[1..]); }
                        None => { want.push(""); new.push(""); }
                        Some(b'-') => want.push(&line[1..]),
                        Some(b'+') => new.push(&line[1..]),
                        _ => return Err(format!("Update File {name}: hunk line {line:?} starts with neither space, - nor +").into()),
                    }
                }
                let at = find(&file, &want, cursor).ok_or_else(|| {
                    format!(
                        "Update File {name}: these lines were not found:\n{}",
                        want.join("\n")
                    )
                })?;
                cursor = at + new.len();
                file.splice(at..at + want.len(), new);
            }
            let new = file.join("\n");
            if target != name {
                changes.push(Change {
                    path,
                    old: old.clone(),
                    new: None,
                });
            }
            changes.push(Change {
                path: absolute(dir, target.trim()),
                old,
                new: Some(new),
            });
            summary.push(format!("M {target}"));
        } else if !header.trim().is_empty() {
            return Err(format!("unexpected patch line {header:?}").into());
        }
        for change in &changes[before..] {
            budget = budget
                .checked_sub(change.old.len() + change.new.as_ref().map_or(0, String::len))
                .ok_or("patch exceeds 8 MiB of file changes")?;
        }
    }
    Ok((summary.join("\n"), changes))
}

fn find(file: &[&str], want: &[&str], from: usize) -> Option<usize> {
    if want.is_empty() {
        return Some(from.min(file.len()));
    }
    let tail = file.get(from..)?;
    let norms: [fn(&str) -> &str; 3] = [|s| s, |s| s.trim_end_matches([' ', '\t']), str::trim];
    norms.iter().find_map(|norm| {
        tail.windows(want.len())
            .position(|candidate| candidate.iter().zip(want).all(|(a, b)| norm(a) == norm(b)))
            .map(|at| at + from)
    })
}
