# Grok harness ABI 1.2

Grok plans its ACP command, home environment, advertised authentication method,
and Code Mode behavior through operation 14. The host resolves the executable
and workspace, checks and copies credentials, runs the process, and applies
the adapter's decisions to decoded ACP frames.

- Operation 14 accepts four fields. They are the staged home, resolved
  workspace, permission bypass boolean, and Code Mode boolean. Its reply is
  `plan`, the authentication method, `plain` or `code-mode`, the environment
  assignment, and the argument vector. The host frees the owned reply.
- Operation 15 accepts the tool name from a permission request in Code Mode.
  It returns `refuse` for MCP tools outside the `agentpack__` namespace and
  `allow` for requests handled by the host's normal permission rules.
- The new operations advertise bits 13 and 14 (`0x6000`). Existing terminal,
  login, profile and agent-frame operations retain their contracts. The host
  falls back to those operations and its host policy when the new operations
  are unavailable.
