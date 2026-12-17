use super::super::{io_error, plain_scalar, required_document, unsupported, write_rendered, Error};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub(super) fn project(
    snapshot: &Path,
    module: &str,
    files: Vec<&Path>,
    skills: &mut BTreeSet<String>,
    members: &mut BTreeSet<PathBuf>,
) -> Result<(), Error> {
    for source in files {
        let filename = source.file_name().unwrap().to_str().unwrap();
        let (stem, _) = filename.rsplit_once('.').unwrap();
        if !plain_scalar(stem) {
            return Err(unsupported(format!(
                "rule filename {filename} for {module}"
            )));
        }
        let mut folder = stem.to_owned();
        if !skills.insert(folder.clone()) {
            folder = format!("{stem}-rule");
            let mut suffix = 2;
            while !skills.insert(folder.clone()) {
                folder = format!("{stem}-rule-{suffix}");
                suffix += 1;
            }
        }
        let data = required_document(&snapshot.join(source))?;
        let rendered = render(&data, stem, &folder)
            .ok_or_else(|| unsupported(format!("rule frontmatter in {filename} for {module}")))?;
        let member = Path::new("skills").join(folder);
        let target = snapshot.join(&member);
        fs::create_dir_all(&target).map_err(|error| io_error(&target, error))?;
        write_rendered(&target.join("SKILL.md"), rendered)?;
        members.insert(member);
    }
    Ok(())
}

// shortcut: accept plain rule fields and one unquoted glob until the full YAML renderer moves.
fn render(bytes: &[u8], stem: &str, folder: &str) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?.strip_prefix("---\n")?;
    let (header, body) = text.split_once("\n---\n")?;
    let mut fields = BTreeMap::new();
    for line in header.split('\n') {
        let (key, value) = line.split_once(": ")?;
        let valid = match key {
            "name" | "description" => plain_scalar(value),
            "alwaysApply" | "disable-model-invocation" => matches!(value, "true" | "false"),
            "globs" => {
                !value.is_empty()
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric()
                            || matches!(byte, b'/' | b'*' | b'.' | b'_' | b'-' | b'?')
                    })
            }
            _ => false,
        };
        if !valid || fields.insert(key, value).is_some() {
            return None;
        }
    }
    let name = if stem == folder {
        fields.get("name").copied().unwrap_or(stem)
    } else {
        folder
    };
    let description = fields.get("description")?;
    let mut output = format!("---\nname: {name}\ndescription: {description}\n");
    if fields.get("disable-model-invocation") == Some(&"true") {
        output.push_str("disable-model-invocation: true\n");
    }
    output.push_str("---\n\n");
    let always = fields.get("alwaysApply") == Some(&"true");
    let glob = fields.get("globs");
    if always || glob.is_some() {
        output.push_str("## Original rule scope\n");
        if always {
            output.push_str("- Applies in every session.\n");
        }
        if let Some(glob) = glob {
            output.push_str(&format!("- Original Cursor globs: `{glob}`\n"));
        }
        output.push('\n');
    }
    output.push_str(body.trim_start_matches('\n'));
    if !output.ends_with('\n') {
        output.push('\n');
    }
    Some(output)
}
