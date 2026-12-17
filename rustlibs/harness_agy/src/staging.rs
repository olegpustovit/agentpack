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
