// Fields are separated by a NUL so the host can write the two files verbatim.
macro_rules! companions {
    ($settings:literal) => {
        concat!(r#"{"name":"agentpack-bundle","version":"1.0.0","description":"Merged pack.lock plugins/skills; optional user settings.json and .claude.json"}"#, "\0", $settings).as_bytes()
    };
}

pub(super) fn empty_companions(keep_attribution: &[u8]) -> Option<&'static [u8]> {
    match keep_attribution {
        b"true" => Some(companions!("{\n  \"enabledMcpjsonServers\": []\n}")),
        b"false" => Some(companions!(
            "{\n  \"attribution\": {\n    \"commit\": \"\",\n    \"pr\": \"\"\n  },\n  \"enabledMcpjsonServers\": [],\n  \"includeCoAuthoredBy\": false\n}"
        )),
        _ => None,
    }
}

fn indent(output: &mut Vec<u8>, json: &[u8]) {
    let mut lines = json.split(|byte| *byte == b'\n');
    if let Some(first) = lines.next() {
        output.extend_from_slice(first);
    }
    for line in lines {
        output.extend_from_slice(b"\n  ");
        output.extend_from_slice(line);
    }
}

pub(super) fn mcp_companions(
    output: &mut Vec<u8>,
    keep: &[u8],
    names: &[u8],
    servers: &[u8],
) -> bool {
    if !matches!(keep, b"true" | b"false")
        || !names.starts_with(b"[")
        || !names.ends_with(b"]")
        || !servers.starts_with(b"{")
        || !servers.ends_with(b"}")
        || names.contains(&0)
        || servers.contains(&0)
        || names.len().saturating_add(servers.len()) > 1 << 20
    {
        return false;
    }
    output.extend_from_slice(b"mcp\0{");
    if keep == b"false" {
        output.extend_from_slice(
            b"\n  \"attribution\": {\n    \"commit\": \"\",\n    \"pr\": \"\"\n  },",
        );
    }
    output.extend_from_slice(b"\n  \"enabledMcpjsonServers\": ");
    indent(output, names);
    if keep == b"false" {
        output.extend_from_slice(b",\n  \"includeCoAuthoredBy\": false");
    }
    output.extend_from_slice(b"\n}\0{\n  \"mcpServers\": ");
    indent(output, servers);
    output.extend_from_slice(b"\n}");
    output.len() <= 1 << 20
}

pub(super) fn hook_command(output: &mut Vec<u8>, executable: &[u8], spec: &[u8]) -> bool {
    if [executable, spec].into_iter().any(|path| {
        path.is_empty()
            || path.len() > 4096
            || path.contains(&0)
            || std::str::from_utf8(path).is_err()
    }) {
        return false;
    }
    output.extend_from_slice(b"plan\0");
    shell_word(output, executable);
    output.extend_from_slice(b" hook-exec command --target claude --spec ");
    shell_word(output, spec);
    true
}

fn shell_word(output: &mut Vec<u8>, word: &[u8]) {
    if !word
        .iter()
        .any(|byte| b" \t\n'\"\\$\x60!&|;()<>*?[]{}".contains(byte))
    {
        output.extend_from_slice(word);
        return;
    }
    output.push(b'\'');
    for &byte in word {
        if byte == b'\'' {
            output.extend_from_slice(b"'\\''");
        } else {
            output.push(byte);
        }
    }
    output.push(b'\'');
}
