# Oh My Pi harness library

The host resolves the executable, staging bundle and optional settings file.
It runs subprocesses, decodes the account response and ACP frame, and applies
steering decisions without sending prompt content through the ABI. Rust
constructs terminal and ACP arguments, selects the login command and account
probe, and decides which steering content the host should apply.

ABI 1.2 keeps operations 1–6. New operations use one buffer per input field and
return a single NUL-delimited output buffer.

| Operation | Capability mask | Input | Output |
| --- | --- | --- | --- |
| 7 | `0x1` | Kind (terminal, acp, code-acp, or code-acp-with-task), bundle, optional settings path, yolo boolean, terminal arguments | `plan` followed by complete argv |
| 8 | `0x2` | Provider ID | Callback type followed by login argv, or `invalid` |
| 9 | `0x4` | None | Timeout followed by account probe argv |

Only launch plans allocate in Rust. The buffer is exactly the output size and
is released through `libap_harness_omp_free`. NUL-containing or oversized argv
falls back to the host for launch planning. Prompt steering uses the native decision.
