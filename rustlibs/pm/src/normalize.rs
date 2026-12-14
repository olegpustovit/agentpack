use std::{fmt::Write, fs, io, path::Path};

// shortcut: normalize existing plugin manifests and legacy MCP, add marketplace and agentpack.toml materialization when needed.
pub fn normalize_plugin_layout(root: &Path) -> io::Result<()> {
    let manifests = [".claude-plugin", ".cursor-plugin", ".codex-plugin"]
        .map(|dir| root.join(dir).join("plugin.json"));
    let Some(source) = manifests.iter().find(|path| path.is_file()) else {
        return Ok(());
    };
    if manifests.iter().any(|path| !path.is_file()) {
        let source = fs::read_to_string(source)?;
        let [name, version, description, display_name] =
            manifest_fields(&source).ok_or(io::ErrorKind::InvalidData)?;
        let fallback = |value: String, default: &str| {
            if value.is_empty() {
                default.to_owned()
            } else {
                value
            }
        };
        let name = fallback(name, "plugin");
        let version = fallback(version, "1.0.0");
        let description = quote(&fallback(description, &display_name));
        let display_name = quote(&fallback(display_name, &name));
        let name = quote(&name);
        let version = quote(&version);
        for (index, path) in manifests.iter().enumerate() {
            if path.is_file() {
                continue;
            }
            let display = if index == 1 {
                format!(",\n  \"displayName\": {display_name}")
            } else {
                String::new()
            };
            let json = format!("{{\n  \"description\": {description}{display},\n  \"name\": {name},\n  \"version\": {version}\n}}");
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, json)?;
        }
    }
    let legacy = root.join(".mcp.json");
    let canonical = root.join("mcp.json");
    if legacy.is_file() && !canonical.is_file() {
        // Go's copy writes a fresh non-executable file.
        fs::write(canonical, fs::read(legacy)?)?;
    }
    Ok(())
}

fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\0'..='\u{1f}' | '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                write!(out, "\\u{:04x}", u32::from(c)).unwrap();
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn manifest_fields(mut json: &str) -> Option<[String; 4]> {
    let keys = ["name", "version", "description", "displayName"];
    let mut fields = [const { String::new() }; 4];
    if ws(json) == "null" {
        return Some(fields);
    }
    json = ws(ws(json).strip_prefix('{')?);
    if !json.starts_with('}') {
        loop {
            let key = string(&mut json)?;
            json = ws(ws(json).strip_prefix(':')?);
            let index = keys.iter().position(|&candidate| candidate == key);
            if let Some(index) = index.filter(|_| json.starts_with('"')) {
                fields[index] = string(&mut json)?;
            } else {
                value(&mut json, 0)?;
                if let Some(index) = index {
                    fields[index].clear();
                }
            }
            json = ws(json);
            let Some(rest) = json.strip_prefix(',') else {
                break;
            };
            json = ws(rest);
        }
    }
    ws(json.strip_prefix('}')?).is_empty().then_some(fields)
}

fn ws(json: &str) -> &str {
    json.trim_matches([' ', '\n', '\r', '\t'])
}

fn string(json: &mut &str) -> Option<String> {
    let mut rest = json.strip_prefix('"')?;
    let mut out = String::new();
    loop {
        let end = rest.find(['"', '\\'])?;
        let (plain, tail) = rest.split_at(end);
        if plain.chars().any(|c| c < ' ') {
            return None;
        }
        out.push_str(plain);
        if let Some(tail) = tail.strip_prefix('"') {
            *json = tail;
            return Some(out);
        }
        let (escape, tail) = tail[1..].split_at_checked(1)?;
        rest = tail;
        out.push(match escape {
            "\"" => '"',
            "\\" => '\\',
            "/" => '/',
            "t" => '\t',
            "r" => '\r',
            "n" => '\n',
            "b" => '\u{8}',
            "f" => '\u{c}',
            "u" => {
                let code = code_unit(&mut rest)?;
                if (0xd800..=0xdbff).contains(&code) {
                    if let Some(mut tail) = rest.strip_prefix("\\u") {
                        let low = code_unit(&mut tail)?;
                        if (0xdc00..=0xdfff).contains(&low) {
                            rest = tail;
                            out.push(char::from_u32(
                                0x10000 + ((code - 0xd800) << 10) + low - 0xdc00,
                            )?);
                            continue;
                        }
                    }
                }
                char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
            }
            _ => return None,
        });
    }
}

fn code_unit(json: &mut &str) -> Option<u32> {
    let (digits, rest) = json.split_at_checked(4)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    *json = rest;
    u32::from_str_radix(digits, 16).ok()
}

fn value(json: &mut &str, depth: usize) -> Option<()> {
    if depth == 128 {
        return None;
    }
    if json.starts_with('"') {
        string(json)?;
    } else if let Some(open @ ('{' | '[')) = json.chars().next() {
        let close = if open == '{' { '}' } else { ']' };
        *json = ws(&json[1..]);
        if !json.starts_with(close) {
            loop {
                if open == '{' {
                    string(json)?;
                    *json = ws(ws(json).strip_prefix(':')?);
                }
                value(json, depth + 1)?;
                *json = ws(json);
                let Some(rest) = json.strip_prefix(',') else {
                    break;
                };
                *json = ws(rest);
            }
        }
        *json = json.strip_prefix(close)?;
    } else {
        let end = json
            .find([',', '}', ']', ' ', '\n', '\r', '\t'])
            .unwrap_or(json.len());
        let (atom, rest) = json.split_at(end);
        if !matches!(atom, "true" | "false" | "null") && !number(atom) {
            return None;
        }
        *json = rest;
    }
    Some(())
}

fn number(mut atom: &str) -> bool {
    fn digits(input: &str) -> (&str, &str) {
        input.split_at(input.bytes().take_while(u8::is_ascii_digit).count())
    }
    atom = atom.strip_prefix('-').unwrap_or(atom);
    let (integer, mut rest) = digits(atom);
    if integer.is_empty() || (integer.len() > 1 && integer.starts_with('0')) {
        return false;
    }
    if let Some(fraction) = rest.strip_prefix('.') {
        let (fraction, tail) = digits(fraction);
        if fraction.is_empty() {
            return false;
        }
        rest = tail;
    }
    if let Some(exponent) = rest.strip_prefix(['e', 'E']) {
        let (exponent, tail) = digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent));
        if exponent.is_empty() {
            return false;
        }
        rest = tail;
    }
    rest.is_empty()
}
