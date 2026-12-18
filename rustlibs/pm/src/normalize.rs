use std::{
    borrow::Cow,
    fmt::{self, Write},
    io::Write as _,
};

// The host resolves the source manifest and applies these bytes to missing layouts.
pub(crate) fn manifest_stubs(json: &[u8]) -> Option<Vec<u8>> {
    let [name, version, description, display_name] =
        manifest_fields(std::str::from_utf8(json).ok()?)?;
    fn or_default<'a>(value: &'a str, default: &'a str) -> &'a str {
        if value.is_empty() {
            default
        } else {
            value
        }
    }
    let name = or_default(&name, "plugin");
    let display = or_default(&display_name, name);
    let description = or_default(&description, &display_name);
    let version = or_default(&version, "1.0.0");
    Some(render_stubs(name, version, description, display))
}

// TOML validation and project-directory defaults precede this projection.
pub(crate) fn project_manifest_stubs(
    name: &[u8],
    version: &[u8],
    description: &[u8],
) -> Option<Vec<u8>> {
    let name = std::str::from_utf8(name).ok()?;
    let version = std::str::from_utf8(version).ok()?;
    let description = std::str::from_utf8(description).ok()?;
    if name.is_empty() || version.is_empty() {
        return None;
    }
    Some(render_stubs(name, version, description, name))
}

fn render_stubs(name: &str, version: &str, description: &str, display: &str) -> Vec<u8> {
    let name = JsonString(name);
    let version = JsonString(version);
    let description = JsonString(description);
    let display = JsonString(display);
    let mut output = crate::output::VARIABLE.with(ap_abi::output::Output::take);
    write!(
        output,
        "{{\n  \"description\": {description},\n  \"name\": {name},\n  \"version\": {version}\n}}\0{{\n  \"description\": {description},\n  \"displayName\": {display},\n  \"name\": {name},\n  \"version\": {version}\n}}"
    ).unwrap();
    output
}

pub(crate) struct JsonString<'a>(pub(crate) &'a str);

impl fmt::Display for JsonString<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        escape_json(self.0, out)?;
        out.write_char('"')
    }
}

pub(crate) struct JsonBytes<'a>(pub(crate) &'a [u8]);

impl fmt::Display for JsonBytes<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        for chunk in self.0.utf8_chunks() {
            escape_json(chunk.valid(), out)?;
            for _ in chunk.invalid() {
                out.write_char('\u{fffd}')?;
            }
        }
        out.write_char('"')
    }
}

fn escape_json(value: &str, out: &mut fmt::Formatter<'_>) -> fmt::Result {
    for c in value.chars() {
        match c {
            '"' => out.write_str("\\\""),
            '\\' => out.write_str("\\\\"),
            '\n' => out.write_str("\\n"),
            '\r' => out.write_str("\\r"),
            '\t' => out.write_str("\\t"),
            '\u{8}' => out.write_str("\\b"),
            '\u{c}' => out.write_str("\\f"),
            '\0'..='\u{1f}' | '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                write!(out, "\\u{:04x}", u32::from(c))
            }
            _ => out.write_char(c),
        }?;
    }
    Ok(())
}

fn manifest_fields(mut json: &str) -> Option<[Cow<'_, str>; 4]> {
    let keys = ["name", "version", "description", "displayName"];
    let mut fields = [const { Cow::Borrowed("") }; 4];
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
                    fields[index] = Cow::Borrowed("");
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

fn string<'a>(json: &mut &'a str) -> Option<Cow<'a, str>> {
    let mut rest = json.strip_prefix('"')?;
    let mut escaped = None::<String>;
    loop {
        let end = rest.find(['"', '\\'])?;
        let (plain, tail) = rest.split_at(end);
        if plain.chars().any(|c| c < ' ') {
            return None;
        }
        if let Some(tail) = tail.strip_prefix('"') {
            *json = tail;
            return Some(match escaped {
                Some(mut out) => {
                    out.push_str(plain);
                    Cow::Owned(out)
                }
                None => Cow::Borrowed(plain),
            });
        }
        let out = escaped.get_or_insert_with(String::new);
        out.push_str(plain);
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
        if !matches!(atom, "true" | "false" | "null")
            && !(number(atom) && atom.parse::<f64>().is_ok_and(f64::is_finite))
        {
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
