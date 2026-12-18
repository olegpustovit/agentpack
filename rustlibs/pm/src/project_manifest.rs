use crate::{
    lock::toml_control,
    normalize::JsonString,
    project_text::{space, Document, Text, TextScratch},
};
use std::{fmt::Write, ops::Range};

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectManifestDecodeError<L = String> {
    Unsupported,
    InvalidModeBase { mode: L, value: L },
    InvalidDependency(L),
    InvalidDependencyField { module: L, field: L },
    UnknownLibraryField(L),
}

/// Decodes the project manifest used for package and harness staging.
/// The host supplies the directory basename used for a missing project name.
/// App/environment policy and other TOML forms require the host decoder.
pub fn decode_project_manifest(
    data: &[u8],
    directory_name: &str,
) -> Result<Vec<u8>, ProjectManifestDecodeError> {
    let mut scratch = ManifestScratch::default();
    let mut out = String::new();
    let result = scratch
        .decode(data, Some(directory_name), false, &mut out)
        .map_err(|error| error.map(str::to_owned));
    scratch.clear();
    result?;
    Ok(out.into_bytes())
}

impl<L> ProjectManifestDecodeError<L> {
    fn map<T>(self, convert: impl Fn(L) -> T) -> ProjectManifestDecodeError<T> {
        use ProjectManifestDecodeError::*;
        match self {
            Unsupported => Unsupported,
            InvalidModeBase { mode, value } => InvalidModeBase {
                mode: convert(mode),
                value: convert(value),
            },
            InvalidDependency(module) => InvalidDependency(convert(module)),
            InvalidDependencyField { module, field } => InvalidDependencyField {
                module: convert(module),
                field: convert(field),
            },
            UnknownLibraryField(field) => UnknownLibraryField(convert(field)),
        }
    }
}

impl ProjectManifestDecodeError<&str> {
    pub(crate) fn json(&self, out: &mut String) {
        match self {
            Self::Unsupported => return,
            Self::InvalidModeBase { mode, value } => write!(
                out,
                r#"{{"error":"invalidModeBase","mode":{},"value":{}}}"#,
                JsonString(mode),
                JsonString(value)
            )
            .unwrap(),
            Self::InvalidDependency(module) => write!(
                out,
                r#"{{"error":"invalidDependency","module":{}}}"#,
                JsonString(module)
            )
            .unwrap(),
            Self::InvalidDependencyField { module, field } => write!(
                out,
                r#"{{"error":"invalidDependencyField","module":{},"value":{}}}"#,
                JsonString(module),
                JsonString(field)
            )
            .unwrap(),
            Self::UnknownLibraryField(field) => write!(
                out,
                r#"{{"error":"unknownLibraryField","value":{}}}"#,
                JsonString(field)
            )
            .unwrap(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ManifestScratch {
    text: TextScratch,
    tables: Vec<Table>,
    used: usize,
}

#[derive(Default)]
struct Table {
    fields: Vec<(Text, Value)>,
    kind: TableKind,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum TableKind {
    #[default]
    Implicit,
    Declared,
    Inline,
}

#[derive(Clone)]
enum Value {
    Table(usize),
    String(Text),
    Strings(Range<usize>),
    Bool(bool),
    Integer(i64),
    ShortDependency(Text),
    TableDependency(usize),
    Unrecognized,
}

impl Value {
    fn table(&self) -> Option<usize> {
        match self {
            Self::Table(table) => Some(*table),
            _ => None,
        }
    }
}

impl ManifestScratch {
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.used = 0;
    }

    pub(crate) fn decode<'a>(
        &'a mut self,
        data: &'a [u8],
        directory: Option<&'a str>,
        project_config: bool,
        out: &mut String,
    ) -> Result<(), ProjectManifestDecodeError<&'a str>> {
        use ProjectManifestDecodeError::Unsupported;
        let doc = Document {
            input: std::str::from_utf8(data).map_err(|_| Unsupported)?,
            directory: directory.unwrap_or_default(),
        };
        if self.read(&doc).is_none() {
            self.clear();
            let parsed = toml_edit::Document::parse(doc.input).map_err(|_| Unsupported)?;
            self.read_table(&doc, parsed.as_table(), TableKind::Implicit);
        }
        self.struct_fields(
            &doc,
            0,
            &[
                "name",
                "version",
                "description",
                "dependencies",
                "modes",
                "mcp",
                "apps",
                "env",
            ],
        );
        let name_from_directory = directory.is_none()
            && self.search(&doc, 0, "name").map_or(true, |index| {
                matches!(self.tables[0].fields[index].1,
                Value::String(value) if doc.get(&self.text, value).is_empty())
            });
        if let Err(error) = self.validate(&doc, project_config) {
            return Err(error.map(|text| doc.get(&self.text, text)));
        }
        if name_from_directory {
            self.field(
                &doc,
                0,
                Text::Literal("nameFromDirectory"),
                Value::Bool(true),
            );
        }
        self.write_table(&doc, 0, out);
        Ok(())
    }

    fn new_table(&mut self, kind: TableKind) -> usize {
        let index = self.used;
        self.used += 1;
        if let Some(table) = self.tables.get_mut(index) {
            table.fields.clear();
            table.kind = kind;
        } else {
            self.tables.push(Table {
                kind,
                ..Table::default()
            });
        }
        index
    }

    fn search(&self, doc: &Document<'_>, table: usize, key: &str) -> Result<usize, usize> {
        self.tables[table]
            .fields
            .binary_search_by(|(name, _)| doc.get(&self.text, *name).cmp(key))
    }

    fn field(&mut self, doc: &Document<'_>, table: usize, key: Text, default: Value) -> &mut Value {
        let position = self.search(doc, table, doc.get(&self.text, key));
        let fields = &mut self.tables[table].fields;
        let index = position.unwrap_or_else(|index| {
            fields.insert(index, (key, default));
            index
        });
        &mut fields[index].1
    }

    fn struct_fields(&mut self, doc: &Document<'_>, table: usize, known: &[&'static str]) {
        let fields = &mut self.tables[table].fields;
        let mut renamed = false;
        fields.retain_mut(|(key, _)| {
            let raw = doc.get(&self.text, *key);
            let Some(name) = known.iter().copied().find(|name| {
                raw.eq_ignore_ascii_case(name)
                    || !raw.is_ascii()
                        && raw
                            .chars()
                            .map(|rune| rune.to_lowercase().next().unwrap())
                            .eq(name.chars())
            }) else {
                return false;
            };
            if raw != name {
                *key = Text::Literal(name);
                renamed = true;
            }
            true
        });
        if renamed {
            fields.sort_by_key(|(key, _)| doc.get(&self.text, *key));
            fields.dedup_by(|next, previous| {
                if doc.get(&self.text, next.0) != doc.get(&self.text, previous.0) {
                    return false;
                }
                previous.1 = next.1.clone();
                true
            });
        }
    }

    fn validate(
        &mut self,
        doc: &Document<'_>,
        project_config: bool,
    ) -> Result<(), ProjectManifestDecodeError<Text>> {
        use ProjectManifestDecodeError::Unsupported;
        for key in ["apps", "env"] {
            if let Ok(index) = self.search(doc, 0, key) {
                let Some(table) = self.tables[0].fields[index].1.table() else {
                    return Err(Unsupported);
                };
                if !project_config {
                    return Err(Unsupported);
                }
                if key == "apps" && !self.valid_app_fields(doc, table) {
                    return Err(Unsupported);
                }
            }
        }
        let name_declared = self.search(doc, 0, "name").is_ok();
        for (key, fallback) in [
            ("name", Text::Directory),
            ("version", Text::Literal("0.0.1")),
            ("description", Text::Literal("")),
        ] {
            let Value::String(value) =
                *self.field(doc, 0, Text::Literal(key), Value::String(Text::Literal("")))
            else {
                return Err(Unsupported);
            };
            let value = if doc.get(&self.text, value).is_empty() {
                fallback
            } else {
                value
            };
            let value = if key == "name" && matches!(doc.get(&self.text, value), "" | ".") {
                Text::Literal("project")
            } else {
                value
            };
            *self.field(doc, 0, Text::Literal(key), Value::String(value)) = Value::String(value);
        }
        self.field(
            doc,
            0,
            Text::Literal("nameDeclared"),
            Value::Bool(name_declared),
        );
        if let Ok(index) = self.search(doc, 0, "mcp") {
            let table = self.tables[0].fields[index].1.table().ok_or(Unsupported)?;
            self.validate_mcp(doc, table).ok_or(Unsupported)?;
        }
        for key in ["dependencies", "modes"] {
            let table = if let Ok(index) = self.search(doc, 0, key) {
                self.tables[0].fields[index].1.table().ok_or(Unsupported)?
            } else {
                let empty = self.new_table(TableKind::Implicit);
                self.field(doc, 0, Text::Literal(key), Value::Table(empty));
                empty
            };
            for index in 0..self.tables[table].fields.len() {
                let (name, value) = self.tables[table].fields[index].clone();
                if key == "dependencies" {
                    self.tables[table].fields[index].1 = match value {
                        Value::String(short) => Value::ShortDependency(short),
                        Value::Table(entry) => {
                            let known = |key| {
                                matches!(key, "path" | "commit" | "tag" | "branch" | "version")
                            };
                            let library = doc.get(&self.text, name).starts_with("library/");
                            let fields = &mut self.tables[entry].fields;
                            for (field, value) in fields.iter() {
                                if !matches!(value, Value::String(_)) {
                                    return Err(
                                        ProjectManifestDecodeError::InvalidDependencyField {
                                            module: name,
                                            field: *field,
                                        },
                                    );
                                }
                                if library && !known(doc.get(&self.text, *field)) {
                                    return Err(ProjectManifestDecodeError::UnknownLibraryField(
                                        *field,
                                    ));
                                }
                            }
                            fields.retain(|(key, _)| known(doc.get(&self.text, *key)));
                            Value::TableDependency(entry)
                        }
                        _ => return Err(ProjectManifestDecodeError::InvalidDependency(name)),
                    };
                } else {
                    self.validate_mode(doc, name, value.table().ok_or(Unsupported)?)?;
                }
            }
        }
        Ok(())
    }

    fn valid_app_fields(&mut self, doc: &Document<'_>, table: usize) -> bool {
        (0..self.tables[table].fields.len()).all(|index| {
            self.tables[table].fields[index]
                .1
                .table()
                .is_some_and(|app| {
                    self.struct_fields(
                        doc,
                        app,
                        &[
                            "run",
                            "cwd",
                            "url_path",
                            "ready_path",
                            "git_identity",
                            "prepare",
                            "port",
                            "env",
                        ],
                    );
                    self.drop_empty_maps(doc, app, &["env"]);
                    self.tables[app].fields.iter().all(|(key, value)| {
                        match doc.get(&self.text, *key) {
                            "run" | "cwd" | "url_path" | "ready_path" | "git_identity" => {
                                matches!(value, Value::String(_))
                            }
                            "prepare" => matches!(value, Value::Strings(_)),
                            "port" => matches!(value, Value::Integer(_)),
                            "env" => value.table().is_some_and(|env| {
                                self.tables[env]
                                    .fields
                                    .iter()
                                    .all(|(_, value)| matches!(value, Value::String(_)))
                            }),
                            _ => true,
                        }
                    })
                })
        })
    }

    fn validate_mode(
        &mut self,
        doc: &Document<'_>,
        name: Text,
        mode: usize,
    ) -> Result<(), ProjectManifestDecodeError<Text>> {
        use ProjectManifestDecodeError::*;
        self.struct_fields(doc, mode, &["base", "enable", "disable"]);
        if self.tables[mode].fields.iter().any(|(key, value)| {
            !matches!(
                (doc.get(&self.text, *key), value),
                ("base", Value::String(_)) | ("enable" | "disable", Value::Strings(_))
            )
        }) {
            return Err(Unsupported);
        }
        let default = Value::String(Text::Literal("all"));
        let Value::String(base) = *self.field(doc, mode, Text::Literal("base"), default.clone())
        else {
            return Err(Unsupported);
        };
        match doc.get(&self.text, base) {
            "" => *self.field(doc, mode, Text::Literal("base"), default.clone()) = default.clone(),
            "all" | "none" => {}
            _ => {
                return Err(InvalidModeBase {
                    mode: name,
                    value: base,
                })
            }
        }
        Ok(())
    }

    fn drop_empty_maps(&mut self, doc: &Document<'_>, table: usize, keys: &[&str]) {
        for &key in keys {
            if let Ok(index) = self.search(doc, table, key) {
                if let Some(value) = self.tables[table].fields[index].1.table() {
                    let value = &self.tables[value];
                    // Go leaves an empty declared map nil and allocates an explicit inline map.
                    if value.kind == TableKind::Declared && value.fields.is_empty() {
                        self.tables[table].fields.remove(index);
                    }
                }
            }
        }
    }

    fn validate_mcp(&mut self, doc: &Document<'_>, mcp: usize) -> Option<()> {
        self.struct_fields(doc, mcp, &["enabled", "servers"]);
        self.drop_empty_maps(doc, mcp, &["servers", "enabled"]);
        for index in 0..self.tables[mcp].fields.len() {
            let (key, value) = &self.tables[mcp].fields[index];
            let table = value.table()?;
            match doc.get(&self.text, *key) {
                "enabled"
                    if self.tables[table]
                        .fields
                        .iter()
                        .all(|(_, value)| matches!(value, Value::Bool(_))) => {}
                "servers" => {
                    for i in 0..self.tables[table].fields.len() {
                        let server = self.tables[table].fields[i].1.table()?;
                        self.validate_server(doc, server)?;
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn validate_server(&mut self, doc: &Document<'_>, server: usize) -> Option<()> {
        self.struct_fields(
            doc,
            server,
            &[
                "type",
                "command",
                "url",
                "cwd",
                "credential",
                "disabled",
                "args",
                "env",
                "headers",
                "oauth",
            ],
        );
        self.drop_empty_maps(doc, server, &["env", "headers"]);
        for index in 0..self.tables[server].fields.len() {
            let (key, value) = &self.tables[server].fields[index];
            match (doc.get(&self.text, *key), value) {
                ("type" | "command" | "url" | "cwd" | "credential", Value::String(_))
                | ("disabled", Value::Bool(_))
                | ("args", Value::Strings(_)) => {}
                ("env" | "headers", Value::Table(table))
                    if self.tables[*table]
                        .fields
                        .iter()
                        .all(|(_, value)| matches!(value, Value::String(_))) => {}
                ("oauth", Value::Table(table)) => self.validate_oauth(doc, *table)?,
                _ => return None,
            }
        }
        Some(())
    }

    fn validate_oauth(&mut self, doc: &Document<'_>, table: usize) -> Option<()> {
        self.struct_fields(
            doc,
            table,
            &[
                "client_id",
                "client_secret",
                "metadata_url",
                "callback_port",
                "scopes",
            ],
        );
        let fields = &mut self.tables[table].fields;
        for (key, value) in fields.iter_mut() {
            *key = match (doc.get(&self.text, *key), value) {
                ("client_id", Value::String(_)) => Text::Literal("clientId"),
                ("client_secret", Value::String(_)) => Text::Literal("clientSecret"),
                ("metadata_url", Value::String(_)) => Text::Literal("metadataUrl"),
                ("callback_port", Value::Integer(_)) => Text::Literal("callbackPort"),
                ("scopes", Value::Strings(_)) => *key,
                _ => return None,
            };
        }
        fields.sort_unstable_by(|(a, _), (b, _)| {
            doc.get(&self.text, *a).cmp(doc.get(&self.text, *b))
        });
        Some(())
    }

    fn write_table(&self, doc: &Document<'_>, table: usize, out: &mut String) {
        out.push('{');
        for (index, (key, value)) in self.tables[table].fields.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            write!(out, "{}:", JsonString(doc.get(&self.text, *key))).unwrap();
            match value {
                Value::Table(table) => self.write_table(doc, *table, out),
                Value::String(value) => {
                    write!(out, "{}", JsonString(doc.get(&self.text, *value))).unwrap()
                }
                Value::Strings(values) => {
                    out.push('[');
                    for (index, value) in doc.strings(&self.text, values.clone()).enumerate() {
                        if index != 0 {
                            out.push(',');
                        }
                        write!(out, "{}", JsonString(value)).unwrap();
                    }
                    out.push(']');
                }
                Value::Bool(value) => write!(out, "{value}").unwrap(),
                Value::Integer(value) => write!(out, "{value}").unwrap(),
                Value::ShortDependency(value) => write!(
                    out,
                    r#"{{"short":{}}}"#,
                    JsonString(doc.get(&self.text, *value))
                )
                .unwrap(),
                Value::TableDependency(table) => {
                    out.push_str(r#"{"table":"#);
                    self.write_table(doc, *table, out);
                    out.push('}');
                }
                Value::Unrecognized => out.push_str("null"),
            }
        }
        out.push('}');
    }

    fn read_table(
        &mut self,
        doc: &Document<'_>,
        table: &dyn toml_edit::TableLike,
        kind: TableKind,
    ) -> usize {
        let index = self.new_table(kind);
        for (key, item) in table.iter() {
            let key = self.text.store(key);
            let value = if let Some(table) = item.as_table() {
                let kind = if table.is_implicit() {
                    TableKind::Implicit
                } else {
                    TableKind::Declared
                };
                Value::Table(self.read_table(doc, table, kind))
            } else if let Some(table) = item.as_inline_table() {
                Value::Table(self.read_table(doc, table, TableKind::Inline))
            } else if let Some(value) = item.as_str() {
                Value::String(self.text.store(value))
            } else if let Some(value) = item.as_bool() {
                Value::Bool(value)
            } else if let Some(value) = item.as_integer() {
                Value::Integer(value)
            } else if let Some(array) = item.as_array() {
                self.text
                    .store_strings(array)
                    .map_or(Value::Unrecognized, Value::Strings)
            } else {
                Value::Unrecognized
            };
            self.tables[index].fields.push((key, value));
        }
        self.tables[index]
            .fields
            .sort_unstable_by_key(|(key, _)| doc.get(&self.text, *key));
        index
    }

    // Keep writer forms allocation-free after warmup.
    fn read(&mut self, doc: &Document<'_>) -> Option<()> {
        let root = self.new_table(TableKind::Implicit);
        let mut table = root;
        for line in doc.input.lines() {
            if line.bytes().any(toml_control) {
                return None;
            }
            let mut rest = space(line);
            if end(rest) {
                continue;
            }
            if let Some(header) = rest.strip_prefix('[') {
                rest = space(header);
                table = root;
                for depth in 0..8 {
                    let key = self.take_key(doc, &mut rest)?;
                    table = match self.search(doc, table, doc.get(&self.text, key)) {
                        Ok(index) => self.tables[table].fields[index].1.table()?,
                        Err(index) => {
                            let subtable = self.new_table(TableKind::Implicit);
                            self.tables[table]
                                .fields
                                .insert(index, (key, Value::Table(subtable)));
                            subtable
                        }
                    };
                    let kind = &mut self.tables[table].kind;
                    if *kind == TableKind::Inline {
                        return None;
                    }
                    if let Some(tail) = rest.strip_prefix(']') {
                        if *kind == TableKind::Declared || !end(tail) {
                            return None;
                        }
                        *kind = TableKind::Declared;
                        break;
                    }
                    if depth == 7 {
                        return None;
                    }
                    rest = space(rest.strip_prefix('.')?);
                }
            } else {
                self.assignment(doc, table, &mut rest, 0)?;
                if !end(rest) {
                    return None;
                }
            }
        }
        Some(())
    }

    fn assignment<'a>(
        &mut self,
        doc: &Document<'a>,
        table: usize,
        rest: &mut &'a str,
        depth: usize,
    ) -> Option<()> {
        let key = self.take_key(doc, rest)?;
        *rest = space(rest.strip_prefix('=')?);
        let index = self.search(doc, table, doc.get(&self.text, key)).err()?;
        let value = self.take_value(doc, rest, depth)?;
        self.tables[table].fields.insert(index, (key, value));
        Some(())
    }

    fn take_key<'a>(&mut self, doc: &Document<'a>, rest: &mut &'a str) -> Option<Text> {
        if rest.starts_with(['"', '\'']) {
            let (key, tail) = doc.quoted(&mut self.text, rest)?;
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
        Some(doc.borrow(key))
    }

    fn take_value<'a>(
        &mut self,
        doc: &Document<'a>,
        rest: &mut &'a str,
        depth: usize,
    ) -> Option<Value> {
        if rest.starts_with(['"', '\'']) {
            let (value, tail) = doc.quoted(&mut self.text, rest)?;
            *rest = space(tail);
            return Some(Value::String(value));
        }
        if rest.starts_with('[') {
            return Some(Value::Strings(doc.array(&mut self.text, rest)?));
        }
        if let Some(tail) = rest.strip_prefix('{') {
            if depth == 8 {
                return None;
            }
            *rest = space(tail);
            let table = self.new_table(TableKind::Inline);
            if !rest.starts_with('}') {
                loop {
                    self.assignment(doc, table, rest, depth + 1)?;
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
}

fn end(value: &str) -> bool {
    let value = space(value);
    value.is_empty() || value.starts_with('#')
}
