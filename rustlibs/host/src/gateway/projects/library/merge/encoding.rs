//! Revisions hash their TOML bytes. Match the Go registry's map encoder so two
//! peers that merge the same heads independently publish the same revision ID.
use super::{Failure, INVALID, Value};
use serde_json::Map;
use std::fmt::Write;

pub(super) fn document(value: &Value) -> Result<String, Failure> {
    let mut output = String::new();
    let mut header = false;
    table(
        &mut output,
        &mut header,
        &mut Vec::new(),
        value.as_object().ok_or(INVALID)?,
    )?;
    Ok(output)
}

fn table<'a>(
    out: &mut String,
    header: &mut bool,
    path: &mut Vec<&'a str>,
    values: &'a Map<String, Value>,
) -> Result<(), Failure> {
    let is_table = |value: &Value| value.is_object() || tables(value).is_some();
    for (name, value) in values.iter().filter(|(_, value)| !is_table(value)) {
        key(out, name);
        out.push_str(" = ");
        inline(out, value)?;
        out.push('\n');
        *header = false;
    }
    for (name, value) in values.iter().filter(|(_, value)| is_table(value)) {
        path.push(name);
        if let Some(children) = tables(value) {
            for child in children {
                heading(out, header, path, true);
                table(out, header, path, child.as_object().ok_or(INVALID)?)?;
            }
        } else {
            heading(out, header, path, false);
            table(out, header, path, value.as_object().ok_or(INVALID)?)?;
        }
        path.pop();
    }
    Ok(())
}

fn tables(value: &Value) -> Option<&[Value]> {
    value
        .as_array()
        .filter(|items| !items.is_empty() && items.iter().all(Value::is_object))
        .map(Vec::as_slice)
}

fn heading(out: &mut String, previous_header: &mut bool, path: &[&str], array: bool) {
    if !out.is_empty() && !*previous_header {
        out.push('\n');
    }
    out.push_str(if array { "[[" } else { "[" });
    for (index, name) in path.iter().enumerate() {
        if index != 0 {
            out.push('.');
        }
        key(out, name);
    }
    out.push_str(if array { "]]\n" } else { "]\n" });
    *previous_header = true;
}

fn inline(out: &mut String, value: &Value) -> Result<(), Failure> {
    match value {
        Value::Array(values) => {
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                inline(out, value)?;
            }
            out.push(']');
        }
        Value::Object(values) => {
            out.push('{');
            for (index, (name, value)) in values.iter().enumerate() {
                if index != 0 {
                    out.push_str(", ");
                }
                key(out, name);
                out.push_str(" = ");
                inline(out, value)?;
            }
            out.push('}');
        }
        Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Value::String(value) => string(out, value),
        Value::Number(value) if value.is_f64() => {
            let start = out.len();
            write!(out, "{}", value.as_f64().ok_or(INVALID)?).unwrap();
            if !out[start..].contains('.') {
                out.push_str(".0");
            }
        }
        Value::Number(value) => write!(out, "{value}").unwrap(),
        Value::Null => return Err(INVALID),
    }
    Ok(())
}

fn key(out: &mut String, name: &str) {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        out.push_str(name);
    } else {
        string(out, name);
    }
}

fn string(out: &mut String, value: &str) {
    if !value.bytes().any(|b| b < 0x20 || matches!(b, b'\'' | 0x7f)) {
        out.push('\'');
        out.push_str(value);
        out.push('\'');
        return;
    }
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..='\x1f' | '\x7f' => write!(out, "\\u{:04X}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}
