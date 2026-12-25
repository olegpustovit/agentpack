# OpenCode harness library

The host resolves the executable, probes its version, parses and merges
OpenCode configuration, and runs the command. The Rust adapter selects the
launch configuration policy, code-mode tool denials, provider login flow,
account probe, and child-session ACP disposition. The host owns JSON framing, file
I/O and credential storage. Config and credential contents stay in the host.

ABI 1.1 preserves operations 1–4. New operations take one buffer per field and
return one NUL-delimited output buffer.

| Operation | Capability mask | Input | Output |
| --- | --- | --- | --- |
| 5 | `0x01` | Major version (0 for unknown), alternate pack config, yolo, code mode | Hexadecimal bit mask. Bits 0–3 select the staged config directory, reading the pack config, setting inline config, and merging v2 skill paths. |
| 6 | `0x02` | Major version and provider ID | Sign-in mode, menu prompt, optional extra prompt, and the auth command prefix. The host appends the provider ID. |
| 7 | `0x04` | None | Timeout and v2 account probe argv |
| 8 | `0x08` | Whether child-session metadata is an array | `collect` or `drop` |
| 9 | `0x10` | None | Built-in tools denied in code mode |

Every Rust operation returns static bytes. The host adapter handles missing
libraries and unsupported operations where a compatibility path exists.
