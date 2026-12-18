use serde_json::{Map, Value};

pub(crate) struct Rule<'a> {
    pub(crate) name: String,
    pub(crate) body: &'a str,
    pub(crate) always: bool,
    pub(crate) globs: Vec<String>,
    pub(crate) description: String,
    disable_model_invocation: bool,
}

impl<'a> Rule<'a> {
    pub(crate) fn parse(text: &'a str, stem: &str) -> Self {
        let (mut fields, body) = split_frontmatter(text);
        let scalar = |key| match fields.get(key) {
            Some(Value::String(value)) => value.clone(),
            Some(value @ (Value::Bool(_) | Value::Number(_))) => value.to_string(),
            _ => String::new(),
        };
        let mut name = scalar("name");
        if name.is_empty() {
            name = stem.to_owned();
        }
        let mut description = scalar("description");
        if description.is_empty() {
            description = body
                .lines()
                .find_map(|line| {
                    let line = line.trim().trim_start_matches('#').trim();
                    let line = line.strip_prefix("- ").unwrap_or(line).trim();
                    (!line.is_empty()).then(|| line.chars().take(160).collect())
                })
                .unwrap_or_else(|| format!("Apply the {stem} rule"));
        }
        let globs = match fields.remove("globs") {
            Some(Value::String(glob)) => vec![glob],
            Some(Value::Array(globs)) => globs
                .into_iter()
                .filter_map(|glob| {
                    if let Value::String(glob) = glob {
                        Some(glob)
                    } else {
                        None
                    }
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            name,
            body,
            globs,
            description,
            always: fields.get("alwaysApply") == Some(&Value::Bool(true)),
            disable_model_invocation: fields.get("disable-model-invocation")
                == Some(&Value::Bool(true)),
        }
    }

    pub(crate) fn skill(&self, renamed: Option<&str>) -> String {
        let mut output = format!(
            "---\nname: {}\ndescription: {}\n",
            scalar(renamed.unwrap_or(&self.name)),
            scalar(&self.description)
        );
        if self.disable_model_invocation {
            output.push_str("disable-model-invocation: true\n");
        }
        output.push_str("---\n\n");
        if self.always || !self.globs.is_empty() {
            output.push_str("## Original rule scope\n");
            if self.always {
                output.push_str("- Applies in every session.\n");
            }
            if !self.globs.is_empty() {
                let globs: Vec<_> = self
                    .globs
                    .iter()
                    .map(|glob| format!("\x60{glob}\x60"))
                    .collect();
                output.push_str(&format!("- Original Cursor globs: {}\n", globs.join(", ")));
            }
            output.push('\n');
        }
        self.finish(output)
    }

    pub(crate) fn native(&self, target: &str) -> String {
        let mut output = format!("---\ndescription: {}\n", scalar(&self.description));
        if target == "agy" {
            if self.always {
                output.push_str("trigger: always_on\n");
            } else if self.globs.is_empty() {
                output.push_str("trigger: model_decision\n");
            } else {
                output.push_str(&format!(
                    "trigger: glob\nglobs: {}\n",
                    scalar(&self.globs.join(","))
                ));
            }
        } else {
            match self.globs.as_slice() {
                [] => (),
                [glob] => output.push_str(&format!("globs: {}\n", scalar(glob))),
                globs => {
                    output.push_str("globs:\n");
                    for glob in globs {
                        output.push_str(&format!("- {}\n", scalar(glob)));
                    }
                }
            }
            if self.always {
                output.push_str("alwaysApply: true\n");
            }
        }
        output.push_str("---\n\n");
        self.finish(output)
    }

    fn finish(&self, mut output: String) -> String {
        output.push_str(self.body.trim_start_matches('\n'));
        if !output.ends_with('\n') {
            output.push('\n');
        }
        output
    }
}

pub(crate) fn split_frontmatter(text: &str) -> (Map<String, Value>, &str) {
    let text = text.trim_start_matches('\u{feff}');
    if let Some(after) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    {
        let mut offset = 0;
        for line in after.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == "---" {
                return (
                    frontmatter(&after[..offset]),
                    after[offset + line.len()..].trim_start_matches('\n'),
                );
            }
            offset += line.len();
        }
    }
    (Map::new(), text)
}

fn frontmatter(header: &str) -> Map<String, Value> {
    let mut normalized = String::new();
    for line in header.lines() {
        let glob = line.trim().strip_prefix("globs:").map(str::trim);
        if let Some(glob) =
            glob.filter(|glob| !glob.is_empty() && !glob.starts_with(['"', '\'', '[']))
        {
            normalized.push_str(&format!(
                "globs: {}\n",
                serde_json::to_string(glob).unwrap()
            ));
        } else {
            normalized.push_str(line);
            normalized.push('\n');
        }
    }
    if let Ok(fields) = serde_saphyr::from_str(&normalized) {
        return fields;
    }
    // Go retries invalid frontmatter a key at a time.
    let mut fields = Map::new();
    let blocks = normalized
        .split_inclusive('\n')
        .fold(Vec::<String>::new(), |mut blocks, line| {
            if !line.starts_with([' ', '\t', '#', '-'])
                && line.split_once(':').is_some_and(|(key, _)| {
                    !key.is_empty() && !key.contains([' ', '\t', '"', '\'', '[', ']', '{', '}'])
                })
            {
                blocks.push(String::new());
            }
            if let Some(block) = blocks.last_mut() {
                block.push_str(line);
            }
            blocks
        });
    for block in blocks {
        if let Ok(parsed) = serde_saphyr::from_str::<Map<String, Value>>(&block) {
            fields.extend(parsed);
        } else if let Some((key, value)) = block.split_once(':') {
            let value = value.lines().map(str::trim).collect::<Vec<_>>().join(" ");
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .or_else(|| {
                    value
                        .strip_prefix('\'')
                        .and_then(|value| value.strip_suffix('\''))
                })
                .unwrap_or(value);
            fields.insert(key.into(), value.into());
        }
    }
    fields
}

pub(crate) fn scalar(value: &str) -> String {
    // The Go renderer uses double quotes when a string has YAML syntax or a scalar type.
    let plain = !value.is_empty()
        && value.trim() == value
        && !value.starts_with([
            '*', '&', '!', '"', '\'', '[', ']', '{', '}', ',', '#', '|', '>', '%', '@', '\x60',
        ])
        && !value.contains(['\n', '\r', '\t'])
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with(':')
        && !matches!(value, "-" | ":" | "?" | "---" | "...")
        && serde_saphyr::from_str::<Value>(value)
            .ok()
            .and_then(|parsed| parsed.as_str().map(|text| text == value))
            == Some(true);
    if plain {
        value.into()
    } else {
        serde_json::to_string(value).unwrap()
    }
}

pub(crate) fn markdown_stem(name: &str) -> Option<&str> {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return None;
    };
    ((extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("mdc"))
        && !matches!(
            stem,
            "README"
                | "CHANGELOG"
                | "LICENSE"
                | "LICENCE"
                | "NOTICE"
                | "CONTRIBUTING"
                | "SECURITY"
                | "CODE_OF_CONDUCT"
                | "AGENTS"
                | "CLAUDE"
                | "GEMINI"
        ))
    .then_some(stem)
}
