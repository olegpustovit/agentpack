use super::{super::Handle, extras};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(crate) struct Output {
    pub(crate) path: PathBuf,
    pub(crate) bytes: Vec<u8>,
    pub(crate) executable: bool,
}

pub(crate) struct Projection {
    pub(crate) files: Vec<Output>,
    pub(crate) warning: bool,
}

pub(super) fn raw_tree(target: &str, component: &str) -> bool {
    matches!(target, "claude" | "cursor" | "grok" | "omp")
        || target == "agy" && component == "agents"
}

pub(crate) fn render(
    target: &str,
    source: &Path,
    bytes: &[u8],
    executable: bool,
    packaged: bool,
    library: Option<&mut Handle>,
) -> Result<Projection, String> {
    let (component, tail) = source
        .to_str()
        .and_then(|path| path.split_once('/'))
        .ok_or("invalid named artifact path")?;
    let command = component == "commands";
    let stem = source
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("invalid artifact name")?;
    let kind = if command { "command" } else { "agent" };
    let mut markdown = Markdown::read(bytes, stem, kind)?;
    let converted = target == "codex" || target == "agy" && command;
    let path = if converted {
        Path::new("skills").join(stem).join("SKILL.md")
    } else if command || target == "opencode" {
        source.into()
    } else {
        Path::new(component).join(Path::new(tail).file_name().unwrap())
    };
    let (keys, warning) = extras::project(target, command, &mut markdown.extras);
    let bytes_to_stage = markdown.render(target, command, converted, keys)?;
    let mut files = Vec::new();
    if packaged && raw_tree(target, component) && source != path {
        files.push(Output {
            path: source.into(),
            bytes: bytes.to_vec(),
            executable,
        });
    }
    files.push(Output {
        path,
        bytes: bytes_to_stage.into_bytes(),
        executable: false,
    });
    if packaged && target == "codex" && !command {
        let instructions = format!("{}\n", markdown.body.trim());
        let (status, [data]) = library.ok_or("Codex agent renderer unavailable")?.invoke(
            13,
            &[
                stem.as_bytes(),
                markdown.description.as_bytes(),
                instructions.as_bytes(),
            ],
            1 << 20,
        )?;
        let data = data
            .strip_prefix(b"agent\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("Codex rejected the agent projection")?;
        files.push(Output {
            path: Path::new("agents").join(format!("{stem}.toml")),
            bytes: data.to_vec(),
            executable: false,
        });
    }
    Ok(Projection { files, warning })
}

pub(crate) fn render_skill(target: &str, bytes: &[u8], folder: &str) -> Result<String, String> {
    let markdown = Markdown::read(bytes, folder, "skill")?;
    let keys = if target == "agy" {
        &[][..]
    } else {
        extras::SKILL
    };
    markdown.render(target, false, true, keys)
}

struct Markdown<'a> {
    name: String,
    description: String,
    body: &'a str,
    manual: bool,
    extras: Map<String, Value>,
}

impl<'a> Markdown<'a> {
    fn read(bytes: &'a [u8], stem: &str, kind: &str) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "artifact is not UTF-8")?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut body = text;
        let mut extras = Map::new();
        if let Some(after) = text
            .strip_prefix("---\n")
            .or_else(|| text.strip_prefix("---\r\n"))
        {
            let mut offset = 0;
            for line in after.split_inclusive('\n') {
                if line.trim_end_matches(['\r', '\n']) == "---" {
                    extras = frontmatter(&after[..offset]);
                    body = after[offset + line.len()..].trim_start_matches('\n');
                    break;
                }
                offset += line.len();
            }
        }
        let text_field = |extras: &mut Map<String, Value>, key: &str| match extras.remove(key) {
            Some(Value::String(value)) => value,
            Some(value @ (Value::Bool(_) | Value::Number(_))) => value.to_string(),
            _ => String::new(),
        };
        let mut name = text_field(&mut extras, "name");
        if name.is_empty() {
            name = stem.into();
        }
        let mut description = text_field(&mut extras, "description");
        if description.is_empty() {
            description = body
                .lines()
                .find_map(|line| {
                    let line = line.trim().trim_start_matches('#').trim();
                    let line = line.strip_prefix("- ").unwrap_or(line).trim();
                    (!line.is_empty()).then(|| line.chars().take(160).collect())
                })
                .unwrap_or_else(|| {
                    if kind == "command" {
                        format!("Run {stem}")
                    } else {
                        format!("Use the {stem} {kind}")
                    }
                });
        }
        let manual = extras.remove("disable-model-invocation") == Some(Value::Bool(true))
            || kind == "command";
        extras.remove("alwaysApply");
        extras.remove("globs");
        Ok(Self {
            name,
            description,
            body,
            manual,
            extras,
        })
    }

    fn render(
        &self,
        target: &str,
        command: bool,
        skill: bool,
        keys: &[&str],
    ) -> Result<String, String> {
        let mut fields = Vec::new();
        let name = ("name", Value::from(self.name.as_str()));
        let description = ("description", Value::from(self.description.as_str()));
        if command && !skill {
            match target {
                "claude" | "grok" => fields.extend([description, name]),
                "opencode" | "omp" => fields.push(description),
                _ => fields.extend([name, description]),
            }
        } else {
            fields.extend([name, description]);
            if skill && self.manual {
                fields.push(("disable-model-invocation", Value::Bool(true)));
            }
        }
        for key in keys {
            if let Some(value) = self.extras.get(*key) {
                fields.push((key, value.clone()));
            }
        }
        let mut output = String::from("---\n");
        let mut options = serde_saphyr::SerializerOptions::default();
        options.folded_wrap_chars = usize::MAX;
        for (key, value) in fields {
            let yaml = serde_saphyr::to_string_with_options(
                &BTreeMap::from([(key, value)]),
                options.clone(),
            )
            .map_err(|_| "could not encode artifact frontmatter")?;
            output.push_str(&yaml);
        }
        output.push_str("---\n\n");
        output.push_str(self.body.trim_start_matches('\n'));
        if !output.ends_with('\n') {
            output.push('\n');
        }
        Ok(output)
    }
}

fn frontmatter(header: &str) -> Map<String, Value> {
    if let Ok(fields) = serde_saphyr::from_str(header) {
        return fields;
    }
    // Match Go's per-field recovery for unquoted values such as argument-hint.
    let mut fields = Map::new();
    let mut blocks: Vec<(String, Vec<&str>)> = Vec::new();
    for line in header.lines() {
        if line.trim().is_empty() || line.trim().starts_with('#') && !line.starts_with(' ') {
            continue;
        }
        if !line.starts_with([' ', '\t']) && !line.starts_with("- ") {
            if let Some((key, _)) = line.split_once(':') {
                if !key.is_empty() && !key.contains([' ', '\t', '\'', '"', '[', ']', '{', '}']) {
                    blocks.push((key.into(), vec![line]));
                    continue;
                }
            }
        }
        if let Some((_, block)) = blocks.last_mut() {
            block.push(line);
        }
    }
    for (key, block) in blocks {
        if let Ok(mut parsed) = serde_saphyr::from_str::<Map<String, Value>>(&block.join("\n")) {
            if parsed.len() == 1 {
                fields.append(&mut parsed);
                continue;
            }
        }
        let text = std::iter::once(block[0].split_once(':').unwrap().1)
            .chain(block.iter().skip(1).copied())
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" ");
        let text = text.trim();
        let text = ['"', '\'']
            .into_iter()
            .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
            .unwrap_or(text);
        fields.insert(key, Value::from(text));
    }
    fields
}

pub(crate) fn write(root: &Path, output: Output) -> Result<(), String> {
    let path = root.join(output.path);
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if output.executable { 0o755 } else { 0o644 })
            .open(&path)?;
        file.write_all(&output.bytes)
    };
    write().map_err(|error| format!("stage {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_projection_warns_before_losing_model_or_scoped_tools() {
        let source = Path::new("agents/review.md");
        let input = b"---\nmodel: sonnet\ntools: Bash(git:*)\n---\nReview a diff.\n";
        let code = render("opencode", source, input, false, true, None).unwrap();
        assert!(code.warning);
        let code = std::str::from_utf8(&code.files[0].bytes).unwrap();
        assert!(code.contains("  bash: true\n"));
        assert!(!code.contains("model:"));
        let omp = render("omp", source, input, false, true, None).unwrap();
        assert!(omp.warning);
        let omp = std::str::from_utf8(&omp.files[0].bytes).unwrap();
        assert!(omp.contains("tools: []\n"));
    }
}
