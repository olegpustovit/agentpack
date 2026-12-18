pub(super) fn hook(event: &[u8]) -> &'static [u8] {
    match event {
        b"PreToolUse" | b"PermissionRequest" => b"tool_call",
        b"PostToolUse" | b"PostToolUseFailure" => b"tool_result",
        b"UserPromptSubmit" => b"input",
        b"Stop" => b"session_stop",
        b"SessionStart" => b"session_start",
        b"SessionEnd" => b"session_shutdown",
        b"PreCompact" => b"session.compacting",
        b"script" => include_bytes!("../../../internal/harness/omp/hooks.js"),
        _ => b"",
    }
}
use super::{input_bytes, ApBuf, PLAN_LIMIT};

pub(super) fn mcp(input: &[ApBuf], remote: bool, output: &mut Vec<u8>) -> Option<()> {
    let fields: &[&[u8]] = if remote {
        &[b"args", b"command", b"cwd", b"enabled", b"env", b"headers", b"oauth", b"type", b"url"]
    } else {
        &[b"args", b"command", b"cwd", b"enabled", b"env", b"type"]
    };
    let servers = input.chunks_exact(fields.len() + 1);
    if !servers.remainder().is_empty() {
        return None;
    }
    output.extend_from_slice(b"plan\0{\n  \"mcpServers\": {");
    for (index, server) in servers.enumerate() {
        let name = unsafe { input_bytes(&server[0]) };
        if !name.starts_with(b"\"")
            || !name.ends_with(b"\"")
            || name.contains(&0)
            || name.len() > PLAN_LIMIT
        {
            return None;
        }
        if index != 0 {
            output.push(b',');
        }
        output.extend_from_slice(b"\n    ");
        output.extend_from_slice(name);
        output.extend_from_slice(b": {");
        let mut comma = false;
        for (field, value) in fields.iter().zip(&server[1..]) {
            let value = unsafe { input_bytes(value) };
            if value.is_empty() {
                continue;
            }
            if value.contains(&0) || value.len() > PLAN_LIMIT - output.len().min(PLAN_LIMIT) {
                return None;
            }
            if comma {
                output.push(b',');
            }
            comma = true;
            output.extend_from_slice(b"\n      \"");
            output.extend_from_slice(field);
            output.extend_from_slice(b"\": ");
            for (index, line) in value.split(|&byte| byte == b'\n').enumerate() {
                if index != 0 {
                    output.extend_from_slice(b"\n      ");
                }
                output.extend_from_slice(line);
            }
            if output.len() > PLAN_LIMIT {
                return None;
            }
        }
        if !comma {
            return None;
        }
        output.extend_from_slice(b"\n    }");
    }
    output.extend_from_slice(if input.is_empty() {
        b"}\n}"
    } else {
        b"\n  }\n}"
    });
    (output.len() <= PLAN_LIMIT).then_some(())
}

pub(super) fn companion(kind: &[u8]) -> Option<&'static [u8]> {
    Some(match kind {
        b"manifest" => br#"{"name":"agentpack-bundle"}"#,
        b"attribution" => {
            br#"---
alwaysApply: true
---

<!-- agentpack:guidance:begin -->
# Attribution policy

Do not add any AI-attribution lines to git commits, pull requests, or other artifacts you author.
Specifically, do not include:

- `Co-Authored-By: <model> <noreply@...>` trailers.
- `Generated with [agent name]` footers, banners, or similar credit lines.
- Tool/agent name signatures in commit messages or PR descriptions.

Write commit messages and PR descriptions as if a human author wrote them.
<!-- agentpack:guidance:end -->
"#
        }
        _ => return None,
    })
}
