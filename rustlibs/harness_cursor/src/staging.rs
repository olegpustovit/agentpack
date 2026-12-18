pub(super) fn hook(input: &[ap_abi::ApBuf], output: &mut Vec<u8>) -> Option<()> {
    let [executable, event, native, spec] = input else { return None };
    let [executable, event, native, spec] = [executable, event, native, spec].map(|arg| unsafe { super::input_bytes(arg) });
    let step: &[u8] = match event {
        b"PreToolUse" | b"PermissionRequest" => b"preToolUse",
        b"PostToolUse" => b"postToolUse",
        b"UserPromptSubmit" => b"beforeSubmitPrompt",
        b"Stop" => b"stop",
        b"SubagentStop" => b"subagentStop",
        b"SessionStart" => b"sessionStart",
        b"SessionEnd" => b"sessionEnd",
        b"PreCompact" => b"preCompact",
        b"PostToolUseFailure" => b"postToolUseFailure",
        b"SubagentStart" => b"subagentStart",
        b"beforeShellExecution" | b"afterShellExecution" | b"beforeMCPExecution"
        | b"afterMCPExecution" | b"beforeReadFile" | b"afterFileEdit"
        | b"afterAgentResponse" | b"afterAgentThought" | b"beforeTabFileRead"
        | b"afterTabFileEdit" | b"workspaceOpen" => event,
        _ => b"",
    };
    if [executable, spec].into_iter().any(|path| {
        path.is_empty() || path.len() > 4096 || path.contains(&0) || std::str::from_utf8(path).is_err()
    }) || !matches!(native, b"native" | b"dispatch") {
        return None;
    }
    output.extend_from_slice(b"plan\0");
    if step.is_empty() {
        return Some(());
    }
    output.extend_from_slice(step);
    output.push(0);
    ap_abi::output::shell_word(output, executable);
    if native == b"native" {
        output.extend_from_slice(b" hook-exec command --target cursor --spec ");
    } else {
        output.extend_from_slice(b" hook-exec dispatch --target cursor --event ");
        output.extend_from_slice(event);
        output.extend_from_slice(b" --specs-dir ");
    }
    ap_abi::output::shell_word(output, spec);
    Some(())
}
use super::{input_bytes, ApBuf, PLAN_LIMIT, PLAN_TAG};

pub(super) const POLICY: &[u8] = concat!(
    r#"{"attributeCommitsToAgent":false,"attributePRsToAgent":false}"#,
    "\0",
    r#"^(Write|Delete|Shell|WriteShellStdin|ComputerUse|MCP:(?!(execute|wait_cell|tool_search)$).*)$"#,
).as_bytes();

pub(super) fn mcp(input: &[ApBuf], remote: bool, output: &mut Vec<u8>) -> Option<()> {
    let fields: &[&[u8]] = if remote {
        &[b"args", b"auth", b"command", b"disabled", b"env", b"headers", b"type", b"url"]
    } else {
        &[b"args", b"command", b"disabled", b"env", b"type"]
    };
    let servers = input.chunks_exact(fields.len() + 1);
    if !servers.remainder().is_empty()
        || input.iter().try_fold(32usize, |len, field| {
            len.checked_add(field.len.checked_mul(7)?)?.checked_add(32)
        })? > PLAN_LIMIT
    {
        return None;
    }
    output.extend_from_slice(PLAN_TAG);
    output.extend_from_slice(b"{\n  \"mcpServers\": {");
    for (index, server) in servers.enumerate() {
        let name = unsafe { input_bytes(&server[0]) };
        if !name.starts_with(b"\"") || !name.ends_with(b"\"") || name.contains(&0) {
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
            if value.contains(&0) {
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
    Some(())
}
