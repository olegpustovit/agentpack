# Antigravity harness library

The host resolves the executable and workspace, starts subprocesses, owns the
login workspace and credentials, and handles ACP JSON framing. The library
builds terminal and ACP argument vectors, supplies login and sign-in probe plans,
and decides quota notices and prompt steering. The host parses the advertised version
with its existing SemVer parser before passing typed fields through the ABI.

ABI 1.1 preserves operations 1–7. Its three capability bits correspond to these
new operations. Each operation takes one buffer per input field and returns one
NUL-delimited output buffer.

| Operation | Capability mask | Input | Output |
| --- | --- | --- | --- |
| 8 | `0x1` | Kind (`terminal`, `acp`, or `code-acp`), mode (`normal` or `yolo`), workspace, terminal arguments | `plan`, followed by the command arguments. ACP plans insert permission bypass and settle duration before the arguments. |
| 9 | `0x2` | Agent name, Antigravity metadata presence, major, minor, patch, prerelease presence | `1` or `0` for prompt steering |
| 10 | `0x4` | None | Temp directory prefix, login screen text, response keys, browser callback input type, verification timeout, usage probe arguments |

Only operation 8 allocates Rust output. It allocates exactly the response size
and frees it through `libap_harness_agy_free`. Launch plans with NUL bytes in
arguments or more than 1 MiB of output use the host path. The host adapter also
handles missing libraries and unsupported operations where a compatibility path exists.
