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

A focused repeat after the competing CPU work subsided measured home
materialization at 0.649 → 0.652 ms, cold Codex setup at 21.254 → 22.771 ms,
and warm Codex setup at 0.355 → 0.376 ms. The cold budget remains open for both
revisions on this host.

## macOS and Windows qualification

On December 14, 2026, the Mac mini and Windows runner built port revision
`a84a1955ba0923c3a91f3698e886b208814ee4c2` with Rust 1.99.1 in an offline
workspace limited to the harness, ABI crate, and allocator. It kept the source
release profile and regenerated the subset lockfile. Source archive SHA-256
`8b7008698ef35239a2732b422d731833e2e41109aac47852268c5ee01d19ae1a`.

| Target | Candidate SHA-256 | Result |
| --- | --- | --- |
| macOS ARM64 | `18d6b8248ced32e90fb38ef86b97c909e10b2acadf96e36bc5b8c8ed5ecb15a3` | Rust release tests and native Go parity passed. Strict local signature verification passed. |
| macOS AMD64 | `04a5729c6aca4f7c50dfa6456f31bb4098f15450bf6a3b965b765bc32a0aa0fe` | Cross-built on Apple Silicon. Runtime remains open. |
| Windows AMD64 | `3c35d327a6388882d9412e1fdd9eaedae0d32e63171c07545f239ed97c7091b4` | MSVC Rust release tests and native Go parity passed. The shell executable fixture runs on Unix. |

Both native Go suites passed parity with the checksum-verified published ABI
1.0 artifacts and forced Go. Windows had 23.09 GiB free at handoff. Developer ID
signing, notarization, macOS AMD64 runtime, and product release remain open.
