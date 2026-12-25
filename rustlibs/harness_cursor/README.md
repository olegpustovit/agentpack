# Cursor harness library

The host resolves the executable, manages Cursor's staged HOME and credential
files, runs subprocesses, and handles ACP JSON framing and lifecycle. The
optional Rust adapter builds the terminal and ACP argument vectors, supplies the
login and logout commands, classifies ACP extensions and failed turns, and
decides which permission requests code mode refuses.

ABI 1.2 keeps operations 1–5. New operations take one buffer per field and
return a single NUL-delimited output buffer.

| Operation | Capability mask | Input | Output |
| --- | --- | --- | --- |
| 6 | `0x1` | Kind (terminal or acp), workspace, yolo boolean, terminal arguments | `plan` followed by complete argv |
| 7 | `0x2` | Login or logout, file credential store boolean | Command argument followed by environment overrides |
| 8 | `0x4` | Last line of agent-message text | `1` or `0` for a failed run |
| 9 | `0x8` | ACP permission kind in code mode | `1` or `0` for refusal |

Only launch plans allocate in Rust. Each uses one allocation of exactly the
response size and releases it through `libap_harness_cursor_free`. NUL-containing
or oversized launch arguments use the host, as do missing libraries and unsupported
operations where a compatibility path exists.
