use super::{ApBuf, PLAN_LIMIT, PLAN_TAG, input_bytes};

pub(super) fn rule(input: &[ApBuf], output: &mut Vec<u8>) -> Option<()> {
    let [always, description, globs, body] = input else { return None };
    let always = match unsafe { input_bytes(always) } {
        b"1" => true,
        b"0" => false,
        _ => return None,
    };
    let [description, globs, body] = [description, globs, body].map(|arg| unsafe { input_bytes(arg) });
    if [description, globs, body].iter().map(|field| field.len()).sum::<usize>() > 16 * 1024 * 1024
        || [description, globs].iter().any(|field| field.contains(&b'\n') || field.contains(&0))
    {
        return None;
    }
    output.extend_from_slice(PLAN_TAG);
    output.extend_from_slice(b"---\ndescription: ");
    output.extend_from_slice(if description.is_empty() { b"\"\"" } else { description });
    let trigger: &[u8] = match (always, globs.is_empty(), description.is_empty()) {
        (true, _, _) => b"always_on",
        (_, false, _) => b"glob",
        (_, _, false) => b"model_decision",
        _ => b"manual",
    };
    output.extend_from_slice(b"\ntrigger: ");
    output.extend_from_slice(trigger);
    if trigger == b"glob" {
        output.extend_from_slice(b"\nglobs: ");
        output.extend_from_slice(globs);
    }
    output.extend_from_slice(b"\n---\n\n");
    output.extend_from_slice(std::str::from_utf8(body).ok()?.trim_start_matches('\n').as_bytes());
    if !output.ends_with(b"\n") {
        output.push(b'\n');
    }
    Some(())
}

pub(super) fn hook(input: &[ApBuf], output: &mut Vec<u8>) -> Option<()> {
    let [executable, event, assets] = input else { return None };
    let [executable, event, assets] = [executable, event, assets].map(|arg| unsafe { input_bytes(arg) });
    let native: &[u8] = match event {
        b"PreToolUse" | b"PermissionRequest" => b"PreToolUse\0grouped\0",
        b"PostToolUse" => b"PostToolUse\0grouped\0",
        b"UserPromptSubmit" => b"PreInvocation\0flat\0",
        b"SessionStart" => b"SessionStart\0flat\0",
        b"Stop" => b"Stop\0flat\0",
        _ => b"",
    };
    if [executable, assets].into_iter().any(|path| {
        path.is_empty() || path.len() > 4096 || path.contains(&0) || std::str::from_utf8(path).is_err()
    }) {
        return None;
    }
    output.extend_from_slice(b"plan\0");
    if native.is_empty() {
        return Some(());
    }
    output.extend_from_slice(native);
    ap_abi::output::shell_word(output, executable);
    output.extend_from_slice(b" hook-exec dispatch --target agy --event ");
    output.extend_from_slice(event);
    output.extend_from_slice(b" --specs-dir ");
    ap_abi::output::shell_word(output, assets);
    Some(())
}

pub(super) fn mcp(input: &[ApBuf], remote: bool, output: &mut Vec<u8>) -> Option<()> {
    let fields: &[&[u8]] = if remote {
        &[b"args", b"command", b"cwd", b"disabled", b"env", b"headers", b"oauth", b"serverUrl"]
    } else {
        &[b"args", b"command", b"cwd", b"disabled", b"env"]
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
        b"manifest" => br#"{
  "name": "agentpack-bundle"
}"#,
        b"agent" => b"---
name: agentpack-code-mode
description: Acts only through agentpack's execute scripts.
tools: [read_file, search_web, ask_question, update_steps, manage_task]
mcpServers: [{name: agentpack}]
mainAgent: true
subagent: false
hidden: true
---
",
        b"attribution" => br#"---
description: Disable AI attribution footers
trigger: always_on
---

# Attribution policy

Do not add any AI-attribution lines to git commits, pull requests, or other artifacts you author.
Specifically, do not include:

- `Co-Authored-By: <model> <noreply@...>` trailers.
- `Generated with [agent name]` footers, banners, or similar credit lines.
- Tool/agent name signatures in commit messages or PR descriptions.

Write commit messages and PR descriptions as if a human author wrote them.
"#,
        _ => return None,
    })
}
