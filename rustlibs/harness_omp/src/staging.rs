pub(super) fn companion(kind: &[u8]) -> Option<&'static [u8]> {
    Some(match kind {
        b"manifest" => br#"{"name":"agentpack-bundle"}"#,
        b"attribution" => br#"---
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
"#,
        _ => return None,
    })
}
