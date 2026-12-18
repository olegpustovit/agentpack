use super::{input_bytes, ApBuf, FRAME_LIMIT};

pub(super) fn mcp(input: &[ApBuf], remote: bool, output: &mut Vec<u8>) -> Option<()> {
    let [name, command, args, disabled, env @ ..] = input else {
        return None;
    };
    let [name, command, args, disabled] =
        [name, command, args, disabled].map(|field| unsafe { input_bytes(field) });
    if name.is_empty()
        || command.is_empty()
        || !matches!(disabled, b"true" | b"false")
        || env.len() % 2 != 0
        || input.iter().try_fold(128, |len: usize, field| {
            len.checked_add(field.len)?.checked_add(8)
        })? > FRAME_LIMIT
        || input
            .iter()
            .any(|field| unsafe { input_bytes(field) }.contains(&0))
    {
        return None;
    }
    output.extend_from_slice(b"plan\0[mcp_servers.");
    output.extend_from_slice(name);
    output.extend_from_slice(b"]\n");
    if !args.is_empty() {
        output.extend_from_slice(b"args = ");
        output.extend_from_slice(args);
        output.push(b'\n');
    }
    if !remote {
        output.extend_from_slice(b"command = ");
        output.extend_from_slice(command);
        output.push(b'\n');
    }
    if disabled == b"true" {
        output.extend_from_slice(b"enabled = false\n");
    }
    if remote {
        output.extend_from_slice(b"url = ");
        output.extend_from_slice(command);
        output.push(b'\n');
    }
    if !env.is_empty() {
        output.extend_from_slice(b"\n[mcp_servers.");
        output.extend_from_slice(name);
        output.extend_from_slice(if remote { b".headers]\n" } else { b".env]\n" });
        for pair in env.chunks_exact(2) {
            output.extend_from_slice(unsafe { input_bytes(&pair[0]) });
            output.extend_from_slice(b" = ");
            output.extend_from_slice(unsafe { input_bytes(&pair[1]) });
            output.push(b'\n');
        }
    }
    (output.len() <= FRAME_LIMIT).then_some(())
}

pub(super) fn companion(kind: &[u8]) -> Option<&'static [u8]> {
    Some(match kind {
        b"manifest" => br#"{"name":"agentpack-bundle"}"#,
        b"plugin" => {
            b"[plugins]
enabled = ['agentpack-bundle']
"
        }
        b"attribution" => {
            br#"# AGENTS.md

<!-- agentpack:no-attribution:begin -->
# Attribution policy

Do not add any AI-attribution lines to git commits, pull requests, or other artifacts you author.
Specifically, do not include:

- `Co-Authored-By: <model> <noreply@...>` trailers.
- `Generated with [agent name]` footers, banners, or similar credit lines.
- Tool/agent name signatures in commit messages or PR descriptions.

Write commit messages and PR descriptions as if a human author wrote them.
<!-- agentpack:no-attribution:end -->
"#
        }
        _ => return None,
    })
}
