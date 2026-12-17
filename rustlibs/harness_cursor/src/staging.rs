pub(super) const POLICY: &[u8] = concat!(
    r#"{"attributeCommitsToAgent":false,"attributePRsToAgent":false}"#,
    "\0",
    r#"^(Write|Delete|Shell|WriteShellStdin|ComputerUse|MCP:(?!(execute|wait_cell|tool_search)$).*)$"#,
).as_bytes();
