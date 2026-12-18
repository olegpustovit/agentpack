pub(super) fn hook(event: &[u8]) -> &'static [u8] {
    match event {
        b"PreToolUse" => b"tool.execute.before",
        b"PostToolUse" => b"tool.execute.after",
        b"UserPromptSubmit" => b"chat.message",
        b"PermissionRequest" => b"permission.ask",
        b"PreCompact" => b"experimental.session.compacting",
        _ => b"",
    }
}
pub(super) fn mcp(
    [endpoint, options, enabled, variables]: [&[u8]; 4],
    remote: bool,
    output: &mut Vec<u8>,
) -> Option<()> {
    let limit = 1 << 20;
    let (begin, end, prefix, option_key, variables_key) = if remote {
        (
            b'"',
            b'"',
            b"{\"type\":\"remote\",\"url\":".as_slice(),
            b",\"oauth\":".as_slice(),
            b",\"headers\":".as_slice(),
        )
    } else {
        (
            b'[',
            b']',
            b"{\"type\":\"local\",\"command\":".as_slice(),
            b",\"cwd\":".as_slice(),
            b",\"environment\":".as_slice(),
        )
    };
    if endpoint.first() != Some(&begin)
        || endpoint.last() != Some(&end)
        || !matches!(enabled, b"true" | b"false")
        || [endpoint, options, variables]
            .into_iter()
            .any(|field| field.len() > limit || field.contains(&0))
        || endpoint.len() + options.len() + variables.len() > limit - 128
    {
        return None;
    }
    output.extend_from_slice(super::MCP_TAG);
    output.extend_from_slice(prefix);
    output.extend_from_slice(endpoint);
    output.extend_from_slice(b",\"enabled\":");
    output.extend_from_slice(enabled);
    for (field, value) in [(option_key, options), (variables_key, variables)] {
        if !value.is_empty() {
            output.extend_from_slice(field);
            output.extend_from_slice(value);
        }
    }
    output.push(b'}');
    Some(())
}

pub(super) fn lsp(
    [command, extensions, env, initialization]: [&[u8]; 4],
    output: &mut Vec<u8>,
) -> Option<()> {
    if [command, extensions]
        .iter()
        .any(|field| field.first() != Some(&b'[') || field.last() != Some(&b']'))
        || [command, extensions, env, initialization]
            .iter()
            .any(|field| field.len() > 1 << 20 || field.contains(&0))
        || command.len() + extensions.len() + env.len() + initialization.len() > (1 << 20) - 128
    {
        return None;
    }
    output.extend_from_slice(super::LSP_TAG);
    output.extend_from_slice(b"{\"command\":");
    output.extend_from_slice(command);
    output.extend_from_slice(b",\"extensions\":");
    output.extend_from_slice(extensions);
    for (field, value) in [
        (b",\"env\":".as_slice(), env),
        (b",\"initialization\":".as_slice(), initialization),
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
