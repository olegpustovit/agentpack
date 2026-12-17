pub(super) fn local_mcp(
    [command, cwd, enabled, environment]: [&[u8]; 4],
    output: &mut Vec<u8>,
) -> Option<()> {
    let limit = 1 << 20;
    if command.first() != Some(&b'[')
        || command.last() != Some(&b']')
        || !matches!(enabled, b"true" | b"false")
        || [command, cwd, environment]
            .into_iter()
            .any(|field| field.len() > limit || field.contains(&0))
        || command.len() + cwd.len() + environment.len() > limit - 128
    {
        return None;
    }
    output.extend_from_slice(super::MCP_TAG);
    output.extend_from_slice(b"{\"type\":\"local\",\"command\":");
    output.extend_from_slice(command);
    output.extend_from_slice(b",\"enabled\":");
    output.extend_from_slice(enabled);
    for (field, value) in [
        (b",\"cwd\":".as_slice(), cwd),
        (b",\"environment\":", environment),
    ] {
        if !value.is_empty() {
            output.extend_from_slice(field);
            output.extend_from_slice(value);
        }
    }
    output.push(b'}');
    Some(())
}

pub(super) fn companion(kind: &[u8]) -> Option<&'static [u8]> {
    Some(match kind {
        b"config" => {
            br#"{
  "$schema": "https://opencode.ai/config.json"
}"#
        }
        b"instructions" => {
            br#"# Attribution policy

Do not add any AI-attribution lines to git commits, pull requests, or other artifacts you author.
Specifically, do not include:

- `Co-Authored-By: <model> <noreply@...>` trailers.
- `Generated with [agent name]` footers, banners, or similar credit lines.
- Tool/agent name signatures in commit messages or PR descriptions.

Write commit messages and PR descriptions as if a human author wrote them.
"#
        }
        b"plugin" => include_bytes!("../../../internal/harness/opencode/hooks_plugin.js"),
        _ => return None,
    })
}
