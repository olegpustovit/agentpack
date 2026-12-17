use crate::{
    lock::toml_control,
    normalize::JsonString,
    project_hash,
    project_text::{Document, Text, TextScratch},
    ProjectHash,
};
use std::{fmt::Write, ops::Range};

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectLockDecodeError<L = String> {
    UnsupportedSyntax,
    VersionConflict,
    UnsupportedVersion(u32),
    InvalidKind { package: usize, value: L },
    MalformedHash { package: usize, module: L, value: L },
}

/// Decodes project lock writer syntax into a camelCase JSON lock record.
/// Legacy tree hashes are removed and counted in legacyContentHashes.
/// The caller checks decoded package pins before cache access.
pub fn decode_project_lock(data: &[u8]) -> Result<Vec<u8>, ProjectLockDecodeError> {
    let mut scratch = LockScratch::default();
    let mut out = String::new();
    let result = scratch
        .decode(data, &mut out)
        .map_err(|error| error.map(str::to_owned));
    scratch.clear();
    result?;
    Ok(out.into_bytes())
}

impl<L> ProjectLockDecodeError<L> {
    fn map<T>(self, convert: impl Fn(L) -> T) -> ProjectLockDecodeError<T> {
        use ProjectLockDecodeError::*;
        match self {
            UnsupportedSyntax => UnsupportedSyntax,
            VersionConflict => VersionConflict,
            UnsupportedVersion(version) => UnsupportedVersion(version),
            InvalidKind { package, value } => InvalidKind {
                package,
                value: convert(value),
            },
            MalformedHash {
                package,
                module,
                value,
            } => MalformedHash {
                package,
                module: convert(module),
                value: convert(value),
            },
        }
    }
}

impl ProjectLockDecodeError<&str> {
    pub(crate) fn json(&self, out: &mut String) {
        match self {
            Self::UnsupportedSyntax => return,
            Self::VersionConflict => out.push_str(r#"{"error":"versionConflict"}"#),
            Self::UnsupportedVersion(version) => {
                write!(out, r#"{{"error":"unsupportedVersion","value":{version}}}"#).unwrap();
            }
            Self::InvalidKind { package, value } => write!(
                out,
                r#"{{"error":"invalidKind","package":{package},"value":{}}}"#,
                JsonString(value)
            )
            .unwrap(),
            Self::MalformedHash {
                package,
                module,
                value,
            } => write!(
                out,
                r#"{{"error":"malformedHash","package":{package},"module":{},"value":{}}}"#,
                JsonString(module),
                JsonString(value)
            )
            .unwrap(),
        }
    }
}

#[derive(Default)]
pub(crate) struct LockScratch {
    text: TextScratch,
    records: Vec<Record>,
    used: usize,
    meta: Option<usize>,
    config: Option<usize>,
    packages: Vec<usize>,
    servers: Vec<usize>,
}

#[derive(Default)]
struct Record {
    fields: Vec<(Text, Value)>,
    tree: Vec<usize>,
}

enum Value {
    String(Text),
    Bool(bool),
    Strings(Range<usize>),
}

#[derive(Clone, Copy)]
enum Section {
    Root,
    Meta,
    Config,
    Package,
    Server,
    Tree,
}

impl LockScratch {
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.used = 0;
        self.meta = None;
        self.config = None;
        self.packages.clear();
        self.servers.clear();
    }

    pub(crate) fn decode<'a>(
        &'a mut self,
        data: &'a [u8],
        out: &mut String,
    ) -> Result<(), ProjectLockDecodeError<&'a str>> {
        use ProjectLockDecodeError::*;
        let doc = Document {
            input: std::str::from_utf8(data).map_err(|_| UnsupportedSyntax)?,
            directory: "",
        };
        let (current, legacy) = self.read(&doc).ok_or(UnsupportedSyntax)?;
        if current != 0 && legacy != 0 && legacy != current {
            return Err(VersionConflict);
        }
        let version = if current == 0 { legacy } else { current };
        if !matches!(version, 2..=4) {
            return Err(UnsupportedVersion(version));
        }
        let mut legacy_hashes = 0;
        for (package, &index) in self.packages.iter().enumerate() {
            let fields = &self.records[index];
            let kind = fields.string(&doc, &self.text, "kind").unwrap_or_default();
            if !matches!(kind, "" | "skill" | "plugin") {
                return Err(InvalidKind {
                    package,
                    value: kind,
                });
            }
            if let Some(value) = fields.string(&doc, &self.text, "content_hash") {
                match project_hash(Some(value.as_bytes())) {
                    ProjectHash::Legacy => legacy_hashes += 1,
                    ProjectHash::Malformed => {
                        return Err(MalformedHash {
                            package,
                            module: fields
                                .string(&doc, &self.text, "module")
                                .unwrap_or_default(),
                            value,
                        })
                    }
                    _ => {}
                }
            }
        }
        self.json(&doc, out, version, legacy_hashes);
        Ok(())
    }

    fn record(&mut self) -> usize {
        let index = self.used;
        self.used += 1;
        if let Some(record) = self.records.get_mut(index) {
            record.fields.clear();
            record.tree.clear();
        } else {
            self.records.push(Record::default());
        }
        index
    }

    // shortcut: accept writer-shaped lock tables and one-line values, defer other TOML syntax until the full parser lands.
    fn read(&mut self, doc: &Document<'_>) -> Option<(u32, u32)> {
        let mut current = None;
        let mut legacy = None;
        let mut section = Section::Root;
        let mut index = 0;
        for line in doc.input.lines() {
            // CRLF is removed by lines(). Other raw ASCII controls are invalid TOML.
            if line.bytes().any(toml_control) {
                return None;
            }
            let line = space(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                index = self.record();
                section = match bare(line) {
                    "[meta]" if self.meta.is_none() => {
                        self.meta = Some(index);
                        Section::Meta
                    }
                    "[config]" if self.config.is_none() => {
                        self.config = Some(index);
                        Section::Config
                    }
                    "[[packages]]" => {
                        self.packages.push(index);
                        Section::Package
                    }
                    "[[mcp_servers]]" => {
                        self.servers.push(index);
                        Section::Server
                    }
                    "[[mcp_servers.tree]]" => {
                        self.records[*self.servers.last()?].tree.push(index);
                        Section::Tree
                    }
                    _ => return None,
                };
                continue;
            }
            let (key, value) = line.split_once('=')?;
            let key = space(key);
            let mut value = space(value);
            if matches!(section, Section::Root) {
                let slot = match key {
                    "lockfile_version" => &mut current,
                    "lockfile-version" => &mut legacy,
                    _ => return None,
                };
                let digits = bare(value);
                if slot.is_some()
                    || digits.starts_with('0') && digits.len() > 1
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                *slot = Some(digits.parse().ok()?);
                continue;
            }
            let fields = &mut self.records[index].fields;
            if fields
                .iter()
                .any(|&(existing, _)| doc.get(&self.text, existing) == key)
            {
                return None;
            }
            let value = match (section, key) {
                (Section::Meta, "name" | "version")
                | (
                    Section::Package,
                    "module" | "kind" | "url" | "owner" | "repo" | "path" | "commit" | "cache_key"
                    | "content_hash" | "name",
                )
                | (
                    Section::Server,
                    "name" | "source" | "launcher" | "status" | "definition" | "requested"
                    | "package" | "version" | "integrity" | "registry" | "host" | "command"
                    | "reason" | "bin" | "tree_digest",
                )
                | (Section::Tree, "path" | "version" | "integrity" | "resolved") => {
                    let (string, rest) = doc.quoted(&mut self.text, value)?;
                    if !bare(rest).is_empty() {
                        return None;
                    }
                    Value::String(string)
                }
                (Section::Package, "direct")
                | (Section::Server, "allow_unpinned")
                | (Section::Tree, "optional") => Value::Bool(match bare(value) {
                    "true" => true,
                    "false" => false,
                    _ => return None,
                }),
                (Section::Config, "disabled_plugins") | (Section::Tree, "os" | "cpu") => {
                    let range = doc.array(&mut self.text, &mut value)?;
                    if !bare(value).is_empty() {
                        return None;
                    }
                    Value::Strings(range)
                }
                _ => return None,
            };
            fields.push((doc.borrow(key), value));
        }
        Some((current.unwrap_or_default(), legacy.unwrap_or_default()))
    }

    fn json(&self, doc: &Document<'_>, out: &mut String, version: u32, legacy_hashes: usize) {
        write!(
            out,
            r#"{{"lockfileVersion":{version},"legacyContentHashes":{legacy_hashes}"#
        )
        .unwrap();
        for (key, record) in [("meta", self.meta), ("config", self.config)] {
            if let Some(record) = record {
                write!(out, r#", "{key}":"#).unwrap();
                self.records[record].start_json(doc, &self.text, out);
                out.push('}');
            }
        }
        if !self.packages.is_empty() {
            out.push_str(",\"packages\":");
            self.write_records(doc, out, &self.packages);
        }
        if !self.servers.is_empty() {
            out.push_str(",\"mcpServers\":[");
            for (index, &server) in self.servers.iter().enumerate() {
                comma(out, index);
                let server = &self.records[server];
                server.start_json(doc, &self.text, out);
                if !server.tree.is_empty() {
                    comma(out, server.fields.len());
                    out.push_str("\"tree\":");
                    self.write_records(doc, out, &server.tree);
                }
                out.push('}');
            }
            out.push(']');
        }
        out.push('}');
    }

    fn write_records(&self, doc: &Document<'_>, out: &mut String, records: &[usize]) {
        out.push('[');
        for (index, &record) in records.iter().enumerate() {
            comma(out, index);
            self.records[record].start_json(doc, &self.text, out);
            out.push('}');
        }
        out.push(']');
    }
}

fn space(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn bare(s: &str) -> &str {
    space(s.split_once('#').map_or(s, |(value, _)| value))
}

fn comma(out: &mut String, index: usize) {
    if index != 0 {
        out.push(',');
    }
}

impl Record {
    fn string<'a>(&self, doc: &Document<'a>, text: &'a TextScratch, key: &str) -> Option<&'a str> {
        self.fields
            .iter()
            .find_map(|&(name, ref value)| match value {
                Value::String(value) if doc.get(text, name) == key => Some(doc.get(text, *value)),
                _ => None,
            })
    }

    fn start_json(&self, doc: &Document<'_>, text: &TextScratch, out: &mut String) {
        out.push('{');
        for &(key, ref value) in &self.fields {
            let key = doc.get(text, key);
            if let Value::String(value) = value {
                if key == "content_hash"
                    && project_hash(Some(doc.get(text, *value).as_bytes())) == ProjectHash::Legacy
                {
                    continue;
                }
            }
            if !out.ends_with('{') {
                out.push(',');
            }
            out.push('"');
            for (index, part) in key.split('_').enumerate() {
                if index == 0 {
                    out.push_str(part);
                } else {
                    out.push(part.as_bytes()[0].to_ascii_uppercase().into());
                    out.push_str(&part[1..]);
                }
            }
            out.push_str("\":");
            match value {
                Value::String(value) => {
                    write!(out, "{}", JsonString(doc.get(text, *value))).unwrap()
                }
                Value::Bool(value) => write!(out, "{value}").unwrap(),
                Value::Strings(values) => {
                    out.push('[');
                    for (index, value) in doc.strings(text, values.clone()).enumerate() {
                        comma(out, index);
                        write!(out, "{}", JsonString(value)).unwrap();
                    }
                    out.push(']');
                }
            }
        }
    }
}
