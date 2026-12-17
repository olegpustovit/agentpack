use crate::{
    lock::{quoted, toml_control},
    normalize::JsonString,
};
use std::{borrow::Cow, collections::BTreeMap, fmt::Write};

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectManifestDecodeError {
    Unsupported,
    InvalidModeBase { mode: String, value: String },
}

/// Validates the PM manifest writer forms and returns the decoded JSON record.
/// The host supplies the directory basename used for a missing project name.
/// App/environment policy and other TOML forms require the host decoder.
pub fn decode_project_manifest(
    data: &[u8],
    directory_name: &str,
) -> Result<Vec<u8>, ProjectManifestDecodeError> {
    use ProjectManifestDecodeError::Unsupported;
    let mut root = document(data).ok_or(Unsupported)?;
    if root.fields.keys().any(|key| {
        !matches!(
            key.as_ref(),
            "name" | "version" | "description" | "dependencies" | "modes" | "mcp"
        )
    }) {
        return Err(Unsupported);
    }
    let name_declared = root.fields.contains_key("name");
    for (key, fallback) in [
        ("name", directory_name),
        ("version", "0.0.1"),
        ("description", ""),
    ] {
        let field = root
            .fields
            .entry(Cow::Borrowed(key))
            .or_insert_with(|| Value::from(""));
        let Value::String(value) = field else {
            return Err(Unsupported);
        };
        if value.is_empty() {
            *value = Cow::Borrowed(fallback);
        }
        if key == "name" && matches!(value.as_ref(), "" | ".") {
            *value = Cow::Borrowed("project");
        }
    }
    root.fields
        .insert(Cow::Borrowed("nameDeclared"), Value::Bool(name_declared));
    if let Some(value) = root.fields.get_mut("mcp") {
        validate_mcp(value).ok_or(Unsupported)?;
    }
    for key in ["dependencies", "modes"] {
        let value = root
            .fields
            .entry(Cow::Borrowed(key))
            .or_insert_with(|| Value::Table(Table::default()));
        let Value::Table(table) = value else {
            return Err(Unsupported);
        };
        for (name, value) in &mut table.fields {
            if key == "dependencies" {
                dependency(name, value).ok_or(Unsupported)?;
            } else {
                validate_mode(name, value)?;
            }
        }
    }
    let mut out = crate::output::string();
    root.json(&mut out);
    Ok(out.into_bytes())
}

impl ProjectManifestDecodeError {
    pub(crate) fn json(&self) -> String {
        match self {
            Self::Unsupported => String::new(),
            Self::InvalidModeBase { mode, value } => format!(
                r#"{{"error":"invalidModeBase","mode":{},"value":{}}}"#,
                JsonString(mode),
                JsonString(value)
            ),
        }
    }
}

#[derive(Default)]
struct Table<'a> {
    fields: BTreeMap<Cow<'a, str>, Value<'a>>,
    kind: TableKind,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum TableKind {
    #[default]
    Implicit,
    Declared,
    Inline,
}

enum Value<'a> {
    Table(Table<'a>),
    String(Cow<'a, str>),
    Strings(Vec<Cow<'a, str>>),
    Bool(bool),
    Integer(i64),
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(value: &'a str) -> Self {
        Self::String(Cow::Borrowed(value))
    }
}

impl<'a> Value<'a> {
    fn table(&mut self) -> Option<&mut Table<'a>> {
        match self {
            Self::Table(table) => Some(table),
            _ => None,
        }
    }

    fn json(&self, out: &mut String) {
        match self {
            Self::Table(table) => table.json(out),
            Self::String(value) => write!(out, "{}", JsonString(value)).unwrap(),
            Self::Strings(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        out.push(',');
                    }
                    write!(out, "{}", JsonString(value)).unwrap();
                }
                out.push(']');
            }
            Self::Bool(value) => write!(out, "{value}").unwrap(),
            Self::Integer(value) => write!(out, "{value}").unwrap(),
        }
    }
}

impl Table<'_> {
    fn json(&self, out: &mut String) {
        out.push('{');
        for (index, (key, value)) in self.fields.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            write!(out, "{}:", JsonString(key)).unwrap();
            value.json(out);
        }
        out.push('}');
    }
}

fn dependency(name: &str, value: &mut Value<'_>) -> Option<()> {
    let mut entry = Table::default();
    match value {
        Value::String(short) => {
            entry
                .fields
                .insert(Cow::Borrowed("short"), Value::String(std::mem::take(short)));
        }
        Value::Table(table) => {
            let known = |key: &str| matches!(key, "path" | "commit" | "tag" | "branch" | "version");
            if table.fields.iter().any(|(key, value)| {
                !matches!(value, Value::String(_)) || name.starts_with("library/") && !known(key)
            }) {
                return None;
            }
            table.fields.retain(|key, _| known(key));
            entry
                .fields
                .insert(Cow::Borrowed("table"), Value::Table(std::mem::take(table)));
        }
        _ => return None,
    }
    *value = Value::Table(entry);
    Some(())
}

fn validate_mode(name: &str, value: &mut Value<'_>) -> Result<(), ProjectManifestDecodeError> {
    use ProjectManifestDecodeError::*;
    let table = value.table().ok_or(Unsupported)?;
    if table.fields.iter().any(|(key, value)| {
        !matches!(
            (key.as_ref(), value),
            ("base", Value::String(_)) | ("enable" | "disable", Value::Strings(_))
        )
    }) {
        return Err(Unsupported);
    }
    let base = table
        .fields
        .entry(Cow::Borrowed("base"))
        .or_insert_with(|| Value::from(""));
    let Value::String(base) = base else {
        return Err(Unsupported);
    };
    match base.as_ref() {
        "" => *base = Cow::Borrowed("all"),
        "all" | "none" => {}
        _ => {
            return Err(InvalidModeBase {
                mode: name.to_owned(),
                value: base.to_string(),
            })
        }
    }
    Ok(())
}

fn validate_mcp(value: &mut Value<'_>) -> Option<()> {
    let mcp = value.table()?;
    mcp.fields.retain(|key, value| {
        !matches!(key.as_ref(), "servers" | "enabled") || !empty_declared_map(value)
    });
    for (key, value) in &mut mcp.fields {
        let table = value.table()?;
        match key.as_ref() {
            "enabled"
                if table
                    .fields
                    .values()
                    .all(|value| matches!(value, Value::Bool(_))) => {}
            "servers" => {
                for server in table.fields.values_mut() {
                    let server = server.table()?;
                    server.fields.retain(|key, value| {
                        !matches!(key.as_ref(), "env" | "headers") || !empty_declared_map(value)
                    });
                    for (field, value) in &mut server.fields {
                        match (field.as_ref(), value) {
                            (
                                "type" | "command" | "url" | "cwd" | "credential",
                                Value::String(_),
                            )
                            | ("disabled", Value::Bool(_))
                            | ("args", Value::Strings(_)) => {}
                            ("env" | "headers", Value::Table(map))
                                if map.fields.values().all(|v| matches!(v, Value::String(_))) => {}
                            ("oauth", Value::Table(oauth)) => validate_oauth(oauth)?,
                            _ => return None,
                        }
                    }
                }
            }
            _ => return None,
        }
    }
    Some(())
}

// Go leaves an empty declared map nil and allocates an explicit inline map.
fn empty_declared_map(value: &Value<'_>) -> bool {
    matches!(value, Value::Table(table) if table.kind == TableKind::Declared && table.fields.is_empty())
}

fn validate_oauth(table: &mut Table<'_>) -> Option<()> {
    if table.fields.iter().any(|(key, value)| {
        !matches!(
            (key.as_ref(), value),
            (
                "client_id" | "client_secret" | "metadata_url",
                Value::String(_)
            ) | ("callback_port", Value::Integer(_))
                | ("scopes", Value::Strings(_))
        )
    }) {
        return None;
    }
    for (toml, json) in [
        ("client_id", "clientId"),
        ("client_secret", "clientSecret"),
        ("metadata_url", "metadataUrl"),
        ("callback_port", "callbackPort"),
    ] {
        if let Some(value) = table.fields.remove(toml) {
            table.fields.insert(Cow::Borrowed(json), value);
        }
    }
    Some(())
}

// shortcut: read writer-style one-line scalars, arrays and inline tables, defer other TOML forms until the full parser lands.
fn document(data: &[u8]) -> Option<Table<'_>> {
    let mut root = Table::default();
    let mut table = &mut root;
    for line in std::str::from_utf8(data).ok()?.lines() {
        if line.bytes().any(toml_control) {
            return None;
        }
        let mut rest = space(line);
        if end(rest) {
            continue;
        }
        if let Some(header) = rest.strip_prefix('[') {
            rest = space(header);
            table = &mut root;
            for depth in 0..8 {
                let key = take_key(&mut rest)?;
                table = table
                    .fields
                    .entry(key)
                    .or_insert_with(|| Value::Table(Table::default()))
                    .table()?;
                if table.kind == TableKind::Inline {
                    return None;
                }
                if let Some(tail) = rest.strip_prefix(']') {
                    if table.kind == TableKind::Declared || !end(tail) {
                        return None;
                    }
                    table.kind = TableKind::Declared;
                    break;
                }
                if depth == 7 {
                    return None;
                }
                rest = space(rest.strip_prefix('.')?);
            }
        } else {
            assignment(table, &mut rest, 0)?;
            if !end(rest) {
                return None;
            }
        }
    }
    Some(root)
}

fn assignment<'a>(table: &mut Table<'a>, rest: &mut &'a str, depth: usize) -> Option<()> {
    let key = take_key(rest)?;
    *rest = space(rest.strip_prefix('=')?);
    let value = take_value(rest, depth)?;
    table.fields.insert(key, value).is_none().then_some(())
}

fn take_key<'a>(rest: &mut &'a str) -> Option<Cow<'a, str>> {
    if rest.starts_with(['"', '\'']) {
        let (key, tail) = quoted(rest)?;
        *rest = space(tail);
        return Some(key);
    }
    let end = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .count();
    if end == 0 {
        return None;
    }
    let (key, tail) = rest.split_at(end);
    *rest = space(tail);
    Some(Cow::Borrowed(key))
}

fn take_value<'a>(rest: &mut &'a str, depth: usize) -> Option<Value<'a>> {
    if rest.starts_with(['"', '\'']) {
        let (value, tail) = quoted(rest)?;
        *rest = space(tail);
        return Some(Value::String(value));
    }
    if let Some(tail) = rest.strip_prefix('[') {
        *rest = space(tail);
        let mut values = Vec::new();
        while !rest.starts_with(']') {
            let (value, tail) = quoted(rest)?;
            values.push(value);
            *rest = space(tail);
            if rest.starts_with(']') {
                break;
            }
            *rest = space(rest.strip_prefix(',')?);
        }
        *rest = space(rest.strip_prefix(']')?);
        return Some(Value::Strings(values));
    }
    if let Some(tail) = rest.strip_prefix('{') {
        if depth == 8 {
            return None;
        }
        *rest = space(tail);
        let mut table = Table {
            kind: TableKind::Inline,
            ..Default::default()
        };
        if !rest.starts_with('}') {
            loop {
                assignment(&mut table, rest, depth + 1)?;
                if rest.starts_with('}') {
                    break;
                }
                *rest = space(rest.strip_prefix(',')?);
            }
        }
        *rest = space(rest.strip_prefix('}')?);
        return Some(Value::Table(table));
    }
    let stop = rest.find([' ', '\t', ',', '}', '#']).unwrap_or(rest.len());
    let (token, tail) = rest.split_at(stop);
    *rest = space(tail);
    match token {
        "true" => Some(Value::Bool(true)),
        "false" => Some(Value::Bool(false)),
        _ => {
            let digits = token.strip_prefix(['+', '-']).unwrap_or(token);
            if digits.starts_with('0') && digits.len() > 1
                || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            Some(Value::Integer(token.parse().ok()?))
        }
    }
}

fn space(value: &str) -> &str {
    value.trim_start_matches([' ', '\t'])
}

fn end(value: &str) -> bool {
    let value = space(value);
    value.is_empty() || value.starts_with('#')
}
