# Codex harness library

## Account usage probe, ABI 1.4

The host resolves Codex, prepares its credential home, manages the stdio
subprocess and 15-second deadline, and decodes the JSON-RPC response into typed
fields. The adapter owns the request sequence, bucket selection and ordering,
plan selection, percentage and duration normalization, and window labeling.

- Operation 11 without inputs returns five NUL-separated fields. The first is
  the CLI subcommand, the second the reply ID, and the next three the request
  lines in send order.
- Operation 11 with inputs starts with a boolean indicating whether the first
  bucket is the legacy singleton. Each bucket carries its key, plan type, and
  three fields for each of its primary and secondary windows. The window
  fields are used percentage, duration in minutes, and Unix reset seconds.
  An empty percentage denotes an absent window. Empty duration and reset
  fields denote absent values.
- The reply starts with a `plan` tag and the selected plan's zero-based input
  bucket index, or an empty field if no plan was reported. Each window then
  carries its bucket index, slot, label suffix, used and remaining percentages,
  optional duration in seconds, and optional Unix reset seconds. Indices let
  the host recover original names and plan text, including embedded NULs.
  Older libraries use the existing host implementation.

## ACP bootstrap, ABI 1.5

Operation 12 advertises capability `0x800`. It accepts two UTF-8 fields,
`true` or `false` for replacing native subagents and enabling Code Mode,
in that order. The reply returns nine NUL-separated fields.

1. Exact adapter package pin, `@agentclientprotocol/codex-acp@2.8.0`.
2. Whether the adapter queues prompts during a turn.
3. Whether it accepts native steering during a turn.
4. The `CODEX_HOME=` environment prefix for the leased home.
5. The `CODEX_CONFIG=` environment prefix for the merged settings object.
6. The optional key `agents.enabled`. Set it to false when present.
7. The optional key `model_catalog_json`. Set it to the filtered catalog path when present.
8. The `mcp_servers.` prefix for staged Code Mode server names.
9. The `.enabled` suffix. Set each key built from fields eight and nine to false when enabling Code Mode.

The host verifies the pin against its preflight pin. The host resolves the
adapter, leases the staged home, merges settings, constructs the process, and
handles I/O. Operation 6 retains its six-field policy for existing hosts and
for rollback to ABI 1.1–1.4. Published ABI 1.0 uses the host policy.
