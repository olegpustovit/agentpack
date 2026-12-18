use super::quoted;
use serde_json::{json, Map, Value};
use std::{ops::Range, path::Path};
use toml_edit::{Document, Item, Table, TableLike};

pub(crate) fn parse_jsonc(data: &[u8]) -> Option<Value> {
    let input = std::str::from_utf8(data).ok()?;
    jsonc_parser::cst::CstRootNode::parse(
        input,
        &jsonc_parser::ParseOptions {
            allow_comments: true,
            allow_trailing_commas: true,
            allow_loose_object_property_names: false,
            allow_missing_commas: false,
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            allow_bare_decimal_point_numbers: false,
            allow_non_finite_numbers: false,
            allow_extended_string_escapes: false,
        },
    )
    .ok()?
    .to_serde_value()
}

fn parse(text: &str) -> Result<Document<&str>, String> {
    Document::parse(text).map_err(|error| format!("parse editable TOML: {}", error.message()))
}

pub(crate) fn decode_toml(text: &str) -> Result<Value, String> {
    Ok(json_table(parse(text)?.as_table()))
}

pub(crate) fn decode_manifest(text: &str, directory: &str) -> Result<Value, String> {
    let doc = parse(text)?;
    let mut value = json_table(doc.as_table());
    let name_declared = value.get("name").is_some();
    value["nameDeclared"] = json!(name_declared);
    for (field, default) in [
        ("name", directory),
        ("version", "0.0.1"),
        ("description", ""),
    ] {
        if value[field].is_null() || value[field] == "" {
            value[field] = json!(default);
        } else if !value[field].is_string() {
            return Err(format!("manifest {field} must be a string"));
        }
    }
    if let Some(dependencies) = value.get_mut("dependencies") {
        let dependencies = dependencies
            .as_object_mut()
            .ok_or("manifest dependencies must be a table")?;
        for (key, dependency) in dependencies {
            *dependency = if dependency.is_string() {
                json!({"short": dependency})
            } else if dependency.is_object() {
                let table = dependency.as_object_mut().unwrap();
                let known = |field: &str| matches!(field, "path" | "commit" | "branch" | "tag" | "version");
                for (field, item) in table.iter() {
                    if !item.is_string() {
                        return Err(format!("parse agentpack.toml: dependency {key:?} field {field:?} must be a string"));
                    }
                    if key.starts_with("library/") && !known(field) {
                        return Err(format!("unknown Library dependency field {field:?}"));
                    }
                }
                table.retain(|field, _| known(field));
                json!({"table": table})
            } else {
                return Err(format!("parse agentpack.toml: dependency {key:?} must be a string or table"));
            };
        }
    }
    if let Some(modes) = value.get_mut("modes") {
        for (name, mode) in modes
            .as_object_mut()
            .ok_or("manifest modes must be a table")?
        {
            if !mode.is_object() {
                return Err(format!("mode {name:?} must be a table"));
            }
            if mode.get("base").is_none() || mode["base"] == "" {
                mode["base"] = json!("all");
            }
            if !matches!(mode["base"].as_str(), Some("all" | "none")) {
                return Err(format!(
                    "parse agentpack.toml: mode: invalid mode base {}: expected all or none",
                    mode["base"]
                ));
            }
        }
    }
    if value.get("apps").is_some() || value.get("env").is_some() {
        crate::gateway::projects::apps_config::parse_manifest_config(text.as_bytes())
            .map_err(|error| format!("parse agentpack.toml apps: {error}"))?;
    }
    Ok(value)
}

fn json_table(table: &dyn TableLike) -> Value {
    Value::Object(
        table
            .iter()
            .map(|(key, item)| (key.to_owned(), json_item(item)))
            .collect(),
    )
}

fn json_item(item: &Item) -> Value {
    if let Some(table) = item.as_table_like() {
        return json_table(table);
    }
    match item {
        Item::ArrayOfTables(tables) => {
            Value::Array(tables.iter().map(|table| json_table(table)).collect())
        }
        Item::Value(value) => json_value(value),
        _ => Value::Null,
    }
}

fn json_value(value: &toml_edit::Value) -> Value {
    use toml_edit::Value as V;
    match value {
        V::String(v) => json!(v.value()),
        V::Integer(v) => json!(v.value()),
        V::Float(v) => json!(v.value()),
        V::Boolean(v) => json!(v.value()),
        V::Datetime(v) => json!(v.value().to_string()),
        V::Array(v) => Value::Array(v.iter().map(json_value).collect()),
        V::InlineTable(v) => json_table(v),
    }
}

struct Expression {
    path: Vec<String>,
    table: Vec<String>,
    header: bool,
    range: Range<usize>,
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |i| i + 1)
}
fn line_end(text: &str, offset: usize) -> usize {
    text[offset..]
        .find('\n')
        .map_or(text.len(), |i| offset + i + 1)
}

fn expressions(text: &str) -> Result<Vec<Expression>, String> {
    let doc = parse(text)?;
    let mut output = Vec::new();
    visit(text, doc.as_table(), &[], &[], &mut output);
    output.sort_by_key(|e| e.range.start);
    Ok(output)
}

fn visit(text: &str, table: &Table, path: &[String], parent: &[String], out: &mut Vec<Expression>) {
    let header = !path.is_empty() && !table.is_implicit() && !table.is_dotted();
    let enclosing = if header { path } else { parent };
    if header {
        if let Some(span) = table.span() {
            let start = line_start(text, span.start);
            out.push(Expression {
                path: path.to_owned(),
                table: path.to_owned(),
                header: true,
                range: start..line_end(text, start),
            });
        }
    }
    for (key, item) in table.iter() {
        let mut path = path.to_owned();
        path.push(key.to_owned());
        match item {
            Item::Table(table_item) => visit(text, table_item, &path, enclosing, out),
            Item::ArrayOfTables(tables) => {
                for table in tables.iter() {
                    visit(text, table, &path, enclosing, out);
                }
            }
            Item::Value(value) => {
                if let Some(span) = value.span() {
                    out.push(Expression {
                        path,
                        table: enclosing.to_owned(),
                        header: false,
                        range: line_start(text, span.start)..line_end(text, span.end),
                    });
                }
            }
            Item::None => {}
        }
    }
}

fn matches(path: &[String], target: &[&str]) -> bool {
    path.iter().map(String::as_str).eq(target.iter().copied())
}

pub(super) fn set(
    text: &str,
    table: &[&str],
    name: &str,
    value: &str,
    only_if_missing: bool,
) -> Result<String, String> {
    let expressions = expressions(text)?;
    let target: Vec<_> = table.iter().copied().chain([name]).collect();
    let line = format!("{} = {value}\n", key(name));
    let mut output = text.to_owned();
    if let Some(found) = expressions
        .iter()
        .find(|expr| !expr.header && matches(&expr.path, &target))
    {
        if !only_if_missing {
            output.replace_range(found.range.clone(), &line);
        }
        return Ok(output);
    }
    if let Some(offset) = expressions
        .iter()
        .filter(|expr| matches(&expr.table, table))
        .map(|expr| expr.range.end)
        .max()
    {
        if !output[..offset].ends_with('\n') && offset > 0 {
            output.insert_str(offset, &format!("\n{line}"));
        } else {
            output.insert_str(offset, &line);
        }
    } else {
        if !text.is_empty() && !text.ends_with('\n') {
            output.push('\n');
        }
        if !text.is_empty() && !text.ends_with("\n\n") {
            output.push('\n');
        }
        output.push_str(&format!(
            "[{}]\n{line}",
            table
                .iter()
                .map(|name| key(name))
                .collect::<Vec<_>>()
                .join(".")
        ));
    }
    Ok(output)
}

pub(super) fn remove(text: &str, target: &[&str]) -> Result<Option<String>, String> {
    let expressions = expressions(text)?;
    let found = expressions
        .iter()
        .position(|expr| !expr.header && matches(&expr.path, target))
        .or_else(|| {
            expressions
                .iter()
                .position(|expr| expr.header && matches(&expr.path, target))
        });
    let Some(index) = found else {
        return Ok(None);
    };
    let expression = &expressions[index];
    let end = if expression.header {
        section_end(text, &expressions, index)
    } else {
        expression.range.end
    };
    let mut output = text.to_owned();
    output.replace_range(expression.range.start..end, "");
    Ok(Some(output))
}

fn section_end(text: &str, expressions: &[Expression], index: usize) -> usize {
    expressions[index + 1..]
        .iter()
        .find(|expr| expr.header)
        .map_or(text.len(), |expr| expr.range.start)
}

pub(super) fn move_sections(text: &str, prefix: &str, replacement: &str) -> Result<String, String> {
    let expressions = expressions(text)?;
    let mut output = text.to_owned();
    for (index, expr) in expressions.iter().enumerate().rev() {
        if expr.header && expr.path.first().is_some_and(|key| key == prefix) {
            output.replace_range(expr.range.start..section_end(text, &expressions, index), "");
        }
    }
    output.truncate(output.trim_end_matches('\n').len());
    if !replacement.is_empty() {
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        output.push_str(replacement);
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    Ok(output)
}

pub(super) fn key(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        value.to_owned()
    } else {
        quoted(value)
    }
}

pub(super) fn array<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    format!(
        "[{}]",
        values
            .into_iter()
            .map(quoted)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub(super) fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

pub(super) fn table(value: &Value) -> impl Iterator<Item = (&str, &Value)> {
    value
        .as_object()
        .into_iter()
        .flat_map(Map::iter)
        .map(|(key, val)| (key.as_str(), val))
}

pub(crate) fn decode_lock(text: &str, path: &Path) -> Result<Value, String> {
    let doc = parse(text)?;
    fn convert(value: Value, section: &str, unknown: &mut Vec<String>) -> Value {
        let allowed: &[&str] = match section {
            "" => &[
                "lockfile_version",
                "lockfile-version",
                "meta",
                "config",
                "packages",
                "mcp_servers",
            ],
            "meta" => &["name", "version"],
            "config" => &["disabled_plugins"],
            "packages" => &[
                "module",
                "direct",
                "kind",
                "url",
                "owner",
                "repo",
                "path",
                "commit",
                "cache_key",
                "content_hash",
                "name",
            ],
            "mcp_servers" => &[
                "name",
                "source",
                "launcher",
                "status",
                "definition",
                "requested",
                "package",
                "version",
                "integrity",
                "registry",
                "host",
                "command",
                "allow_unpinned",
                "reason",
                "bin",
                "tree_digest",
                "tree",
            ],
            "mcp_servers.tree" => &[
                "path",
                "version",
                "integrity",
                "resolved",
                "optional",
                "os",
                "cpu",
            ],
            _ => return value,
        };
        match value {
            Value::Object(table) => {
                let mut out = Map::new();
                for (key, value) in table {
                    if !allowed.contains(&key.as_str()) {
                        let name = if section.is_empty() {
                            key
                        } else {
                            format!("{section}.{key}")
                        };
                        unknown.push(name);
                        continue;
                    }
                    let mut parts = key.split('_');
                    let mut name = parts.next().unwrap().to_owned();
                    for part in parts {
                        let mut chars = part.chars();
                        name.extend(chars.next().unwrap().to_uppercase());
                        name.extend(chars);
                    }
                    out.insert(
                        name,
                        if section.is_empty() || key == "tree" {
                            let child = if section.is_empty() { key } else { format!("{section}.{key}") };
                            convert(value, &child, unknown)
                        } else {
                            value
                        },
                    );
                }
                Value::Object(out)
            }
            Value::Array(values) => Value::Array(values.into_iter().map(|value| convert(value, section, unknown)).collect()),
            _ => value,
        }
    }
    let mut unknown = Vec::new();
    let result = convert(json_table(doc.as_table()), "", &mut unknown);
    if !unknown.is_empty() {
        fn field_offset(table: &dyn TableLike, field: &str) -> Option<usize> {
            if let Some(item) = table.get(field) {
                return item.span().map(|span| span.start);
            }
            let (section, rest) = field.split_once('.')?;
            let item = table.get(section)?;
            if let Some(entries) = item.as_array_of_tables() {
                return entries.iter().find_map(|entry| field_offset(entry, rest));
            }
            field_offset(item.as_table_like()?, rest)
        }
        unknown.sort_by_key(|field| field_offset(doc.as_table(), field).unwrap_or(usize::MAX));
        return Err(format!("parse lockfile: unsupported field(s) {} in {}; run \x60agentpack lock\x60 to regenerate it", unknown.join(", "), path.display()));
    }
    Ok(result)
}
