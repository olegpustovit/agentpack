use crate::{
    lock::{quoted, toml_control},
    normalize::JsonString,
    project_hash, ProjectHash,
};
use std::{borrow::Cow, fmt::Write};

#[derive(Debug, PartialEq, Eq)]
pub enum ProjectLockDecodeError {
    UnsupportedSyntax,
    VersionConflict,
    UnsupportedVersion(u32),
    InvalidKind {
        package: usize,
        value: String,
    },
    MalformedHash {
        package: usize,
        module: String,
        value: String,
    },
}

/// Decodes project lock writer syntax into a camelCase JSON lock record.
/// Legacy tree hashes are removed and counted in legacyContentHashes.
/// The caller checks decoded package pins before cache access.
pub fn decode_project_lock(data: &[u8]) -> Result<Vec<u8>, ProjectLockDecodeError> {
    use ProjectLockDecodeError::*;
    let mut lock = read(data).ok_or(UnsupportedSyntax)?;
    let current = lock.version.unwrap_or_default();
    let legacy = lock.legacy_version.unwrap_or_default();
    if current != 0 && legacy != 0 && legacy != current {
        return Err(VersionConflict);
    }
    let version = if current == 0 { legacy } else { current };
    if !matches!(version, 2..=4) {
        return Err(UnsupportedVersion(version));
    }
    let mut legacy_hashes = 0;
    for (package, fields) in lock.packages.iter_mut().enumerate() {
        let kind = fields.string("kind").unwrap_or_default();
        if !matches!(kind, "" | "skill" | "plugin") {
            return Err(InvalidKind {
                package,
                value: kind.to_owned(),
            });
        }
        if let Some(value) = fields.string("content_hash") {
            match project_hash(Some(value.as_bytes())) {
                ProjectHash::Legacy => {
                    fields.0.retain(|(key, _)| *key != "content_hash");
                    legacy_hashes += 1;
                }
                ProjectHash::Malformed => {
                    return Err(MalformedHash {
                        package,
                        module: fields.string("module").unwrap_or_default().to_owned(),
                        value: value.to_owned(),
                    })
                }
                _ => {}
            }
        }
    }
    Ok(lock.json(version, legacy_hashes).into_bytes())
}

impl ProjectLockDecodeError {
    pub(crate) fn json(&self) -> String {
        match self {
            Self::UnsupportedSyntax => String::new(),
            Self::VersionConflict => r#"{"error":"versionConflict"}"#.to_owned(),
            Self::UnsupportedVersion(version) => {
                format!(r#"{{"error":"unsupportedVersion","value":{version}}}"#)
            }
            Self::InvalidKind { package, value } => format!(
                r#"{{"error":"invalidKind","package":{package},"value":{}}}"#,
                JsonString(value)
            ),
            Self::MalformedHash {
                package,
                module,
                value,
            } => format!(
                r#"{{"error":"malformedHash","package":{package},"module":{},"value":{}}}"#,
                JsonString(module),
                JsonString(value)
            ),
        }
    }
}

#[derive(Default)]
struct Lock<'a> {
    version: Option<u32>,
    legacy_version: Option<u32>,
    meta: Option<Record<'a>>,
    config: Option<Record<'a>>,
    packages: Vec<Record<'a>>,
    servers: Vec<(Record<'a>, Vec<Record<'a>>)>,
}

#[derive(Default)]
struct Record<'a>(Vec<(&'a str, Value<'a>)>);

enum Value<'a> {
    String(Cow<'a, str>),
    Bool(bool),
    Strings(Vec<Cow<'a, str>>),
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

// shortcut: accept writer-shaped lock tables and one-line values, defer other TOML syntax until the full parser lands.
fn read(data: &[u8]) -> Option<Lock<'_>> {
    let mut lock = Lock::default();
    let mut section = Section::Root;
    for line in std::str::from_utf8(data).ok()?.lines() {
        // CRLF is removed by lines(). Other raw ASCII controls are invalid TOML.
        if line.bytes().any(toml_control) {
            return None;
        }
        let line = space(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            section = match bare(line) {
                "[meta]" if lock.meta.is_none() => {
                    lock.meta = Some(Record::default());
                    Section::Meta
                }
                "[config]" if lock.config.is_none() => {
                    lock.config = Some(Record::default());
                    Section::Config
                }
                "[[packages]]" => {
                    lock.packages.push(Record::default());
                    Section::Package
                }
                "[[mcp_servers]]" => {
                    lock.servers.push((Record::default(), Vec::new()));
                    Section::Server
                }
                "[[mcp_servers.tree]]" => {
                    lock.servers.last_mut()?.1.push(Record::default());
                    Section::Tree
                }
                _ => return None,
            };
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = space(key);
        let value = space(value);
        let fields = match section {
            Section::Root => {
                let slot = match key {
                    "lockfile_version" => &mut lock.version,
                    "lockfile-version" => &mut lock.legacy_version,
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
            Section::Meta => lock.meta.as_mut()?,
            Section::Config => lock.config.as_mut()?,
            Section::Package => lock.packages.last_mut()?,
            Section::Server => &mut lock.servers.last_mut()?.0,
            Section::Tree => lock.servers.last_mut()?.1.last_mut()?,
        };
        if fields.0.iter().any(|(existing, _)| *existing == key) {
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
                "name" | "source" | "launcher" | "status" | "definition" | "requested" | "package"
                | "version" | "integrity" | "registry" | "host" | "command" | "reason" | "bin"
                | "tree_digest",
            )
            | (Section::Tree, "path" | "version" | "integrity" | "resolved") => {
                let (string, rest) = quoted(value)?;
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
                Value::Strings(strings(value)?)
            }
            _ => return None,
        };
        fields.0.push((key, value));
    }
    Some(lock)
}

fn space(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn bare(s: &str) -> &str {
    space(s.split_once('#').map_or(s, |(value, _)| value))
}

fn strings(mut rest: &str) -> Option<Vec<Cow<'_, str>>> {
    rest = space(rest.strip_prefix('[')?);
    let mut values = Vec::new();
    while !rest.starts_with(']') {
        let (value, tail) = quoted(rest)?;
        values.push(value);
        rest = space(tail);
        if rest.starts_with(']') {
            break;
        }
        rest = space(rest.strip_prefix(',')?);
    }
    bare(rest.strip_prefix(']')?).is_empty().then_some(values)
}

impl Lock<'_> {
    fn json(&self, version: u32, legacy_hashes: usize) -> String {
        let mut out = crate::output::string();
        write!(
            out,
            r#"{{"lockfileVersion":{version},"legacyContentHashes":{legacy_hashes}"#
        )
        .unwrap();
        for (key, fields) in [("meta", &self.meta), ("config", &self.config)] {
            if let Some(fields) = fields {
                write!(out, r#", "{key}":"#).unwrap();
                fields.start_json(&mut out);
                out.push('}');
            }
        }
        if !self.packages.is_empty() {
            out.push_str(",\"packages\":");
            records(&mut out, &self.packages);
        }
        if !self.servers.is_empty() {
            out.push_str(",\"mcpServers\":[");
            for (index, (server, tree)) in self.servers.iter().enumerate() {
                comma(&mut out, index);
                server.start_json(&mut out);
                if !tree.is_empty() {
                    comma(&mut out, server.0.len());
                    out.push_str("\"tree\":");
                    records(&mut out, tree);
                }
                out.push('}');
            }
            out.push(']');
        }
        out.push('}');
        out
    }
}

fn records(out: &mut String, records: &[Record<'_>]) {
    out.push('[');
    for (index, record) in records.iter().enumerate() {
        comma(out, index);
        record.start_json(out);
        out.push('}');
    }
    out.push(']');
}

fn comma(out: &mut String, index: usize) {
    if index != 0 {
        out.push(',');
    }
}

impl Record<'_> {
    fn string(&self, key: &str) -> Option<&str> {
        self.0.iter().find_map(|(name, value)| match value {
            Value::String(value) if *name == key => Some(value.as_ref()),
            _ => None,
        })
    }

    fn start_json(&self, out: &mut String) {
        out.push('{');
        for (index, (key, value)) in self.0.iter().enumerate() {
            comma(out, index);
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
                Value::String(value) => write!(out, "{}", JsonString(value)).unwrap(),
                Value::Bool(value) => write!(out, "{value}").unwrap(),
                Value::Strings(values) => {
                    out.push('[');
                    for (index, value) in values.iter().enumerate() {
                        comma(out, index);
                        write!(out, "{}", JsonString(value)).unwrap();
                    }
                    out.push(']');
                }
            }
        }
    }
}
