use super::super::{plain_scalar, Handle};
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
) -> Result<Vec<Output>, String> {
    let (component, tail) = source
        .to_str()
        .and_then(|path| path.split_once('/'))
        .ok_or("invalid named artifact path")?;
    let command = component == "commands";
    let stem = source
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("invalid artifact name")?;
    let (name, description, body, manual) = markdown(bytes, stem, command)
        .ok_or_else(|| format!("unsupported frontmatter in {}", source.display()))?;
    let (path, fields) = match (target, command) {
        ("codex", _) | ("agy", true) => (
            Path::new("skills").join(stem).join("SKILL.md"),
            format!(
                "name: {name}\ndescription: {description}{}",
                if manual {
                    "\ndisable-model-invocation: true"
                } else {
                    ""
                }
            ),
        ),
        ("claude" | "grok", true) => (
            source.into(),
            format!("description: {description}\nname: {name}"),
        ),
        ("omp" | "opencode", true) => (source.into(), format!("description: {description}")),
        _ => (
            if command || target == "opencode" {
                source.into()
            } else {
                Path::new(component).join(Path::new(tail).file_name().unwrap())
            },
            format!("name: {name}\ndescription: {description}"),
        ),
    };
    let mut outputs = Vec::new();
    if packaged && raw_tree(target, component) && source != path {
        outputs.push(Output {
            path: source.into(),
            bytes: bytes.to_vec(),
            executable,
        });
    }
    let body = body.trim_start_matches('\n');
    let newline = if body.is_empty() || body.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    outputs.push(Output {
        path,
        bytes: format!("---\n{fields}\n---\n\n{body}{newline}").into_bytes(),
        executable: false,
    });
    if packaged && target == "codex" && !command {
        let instructions = format!("{}\n", body.trim());
        let (status, [data]) = library.ok_or("Codex agent renderer unavailable")?.invoke(
            13,
            &[
                stem.as_bytes(),
                description.as_bytes(),
                instructions.as_bytes(),
            ],
            1 << 20,
        )?;
        let data = data
            .strip_prefix(b"agent\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .ok_or("Codex rejected the agent projection")?;
        outputs.push(Output {
            path: Path::new("agents").join(format!("{stem}.toml")),
            bytes: data.to_vec(),
            executable: false,
        });
    }
    Ok(outputs)
}

// shortcut: refuse richer frontmatter until cross-harness permission and model translation is available.
fn markdown<'a>(
    bytes: &'a [u8],
    stem: &str,
    command: bool,
) -> Option<(String, String, &'a str, bool)> {
    let text = std::str::from_utf8(bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    let (mut name, mut description) = (None, None);
    let mut body = text;
    let mut manual = command;
    if let Some(after) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    {
        body = after;
        let mut closed = false;
        for line in after.split_inclusive('\n') {
            body = &body[line.len()..];
            let line = line.trim_end_matches(['\r', '\n']);
            if line == "---" {
                closed = true;
                break;
            }
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once(": ")?;
            let to = match key {
                "name" => &mut name,
                "description" => &mut description,
                "disable-model-invocation" if matches!(value, "true" | "false") => {
                    manual = command || value == "true";
                    continue;
                }
                _ => return None,
            };
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .or_else(|| {
                    value
                        .strip_prefix('\'')
                        .and_then(|value| value.strip_suffix('\''))
                })
                .unwrap_or(value);
            if to.is_some() || !scalar(value) {
                return None;
            }
            *to = Some(value);
        }
        if !closed {
            return None;
        }
    }
    let name = name.unwrap_or(stem);
    let inferred = || {
        body.lines().find_map(|line| {
            let line = line.trim().trim_start_matches('#').trim();
            let line = line.strip_prefix("- ").unwrap_or(line).trim();
            (!line.is_empty()).then_some(line)
        })
    };
    let description = if let Some(value) = description {
        value.to_owned()
    } else if let Some(value) = inferred() {
        value.chars().take(160).collect()
    } else if command {
        format!("Run {stem}")
    } else {
        format!("Use the {stem} agent")
    };
    (scalar(name) && scalar(&description)).then(|| (name.into(), description, body, manual))
}

fn scalar(value: &str) -> bool {
    if value.contains(['.', '_']) {
        return plain_scalar(&value.replace(['.', '_'], "a"))
            && value.as_bytes()[0].is_ascii_alphabetic();
    }
    plain_scalar(value)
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
