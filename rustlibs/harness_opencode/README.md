# OpenCode harness library

The Go host resolves the executable, probes its version, parses and merges
OpenCode configuration, and runs the command. The Rust adapter selects the
launch configuration policy, code-mode tool denials, provider login flow,
account probe, and child-session ACP disposition. Go owns JSON framing, file
I/O and credential storage. Config and credential contents stay in Go.

ABI 1.1 preserves operations 1–4. New operations take one buffer per field and
return one NUL-delimited output buffer.

| Operation | Capability mask | Input | Output |
| --- | --- | --- | --- |
| 5 | `0x01` | Major version (0 for unknown), alternate pack config, yolo, code mode | Hexadecimal bit mask. Bits 0–3 select the staged config directory, reading the pack config, setting inline config, and merging v2 skill paths. |
| 6 | `0x02` | Major version and provider ID | Sign-in mode, menu prompt, optional extra prompt, and the auth command prefix. The host appends the provider ID. |
| 7 | `0x04` | None | Timeout and v2 account probe argv |
| 8 | `0x08` | Whether child-session metadata is an array | `collect` or `drop` |
| 9 | `0x10` | None | Built-in tools denied in code mode |

Every Rust operation returns static bytes. The Go adapter handles missing
libraries and unsupported operations. Set `AGENTPACK_IMPL_HARNESS_OPENCODE=go`
to force it.

`scripts/qualify-release-lib.sh lib/harness/opencode/v0.1.0` runs the scoped
release-mode parity suite. Set `AGENTPACK_TEST_OPENCODE_LIBRARY` to an absolute
path to test a built release artifact. Set `AGENTPACK_TEST_OPENCODE_LEGACY_LIBRARY`
to the published library to test the real ABI 1.0 fallback.

## Linux qualification

On December 14, 2026, both glibc 2.17 release artifacts passed the native ABI
smoke with ABI 1.1 and capability mask `0x1f`. The native Go package suites
passed on both architectures with the candidate, checksum-verified published
v0.1.0 artifacts, and the forced Go adapter. Rust release tests confirmed zero
allocations for all tested operations. The parity fixture covers startup argv
and environment, all provider flows, the v2 account subprocess, and ACP child
update handling. External OpenCode CLI tests require their own binaries.

| Candidate release artifact | SHA-256 |
| --- | --- |
| Linux AMD64 | `5a207e77134d7922941ba43ef29ce8d36e7faabd0516e3c1d51602f721665903` |
| Linux ARM64 | `fa37638c0d3209b945b9f58df6d3d7be0b3bb5664f61ec87e4effc4abecb7d03` |

Five alternating startup samples on native Linux ARM64 used separately built
`internal/sync` test binaries, `GOMAXPROCS=2`, and 20 iterations per sample.
The base was `d512ec1502aef3e0a9488342935aa7bac62982c9`. The Codex setup
fixture included 32 MiB of history. An unrelated process was competing for CPU
on the two-core host. The cold medians exceeded the 20 ms budget on both builds.

| Startup benchmark | Base median | Port median | Budget |
| --- | ---: | ---: | ---: |
| Home materialization | 0.868 ms | 0.777 ms | 1 ms |
| Codex cold setup | 28.847 ms | 27.105 ms | 20 ms |
| Codex warm setup | 0.693 ms | 0.859 ms | 1 ms |
