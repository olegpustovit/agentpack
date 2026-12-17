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
