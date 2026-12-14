# Cursor harness library

The Go host resolves the executable, manages Cursor's staged HOME and credential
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
or oversized launch arguments use Go, as do missing libraries and unsupported
operations. `AGENTPACK_IMPL_HARNESS_CURSOR=go` forces the Go adapter.

`scripts/qualify-release-lib.sh lib/harness/cursor/v0.1.0` runs the scoped ABI
parity test. It builds a release-mode library by default. To test a packaged
artifact set `AGENTPACK_TEST_CURSOR_LIBRARY` to its absolute path. Set
`AGENTPACK_TEST_CURSOR_LEGACY_LIBRARY` to the published artifact to replace
the test's simulated legacy ABI.

## Linux qualification

On December 14, 2026, both glibc 2.17 release artifacts passed the ABI smoke
with ABI 1.2 and capability mask `0xf`. Native Go package tests on Linux AMD64
and ARM64 passed with the candidate, the checksum-verified published v0.1.0
artifact, and forced Go. Rust release tests confirmed the allocation counts.

| Candidate release artifact | SHA-256 |
| --- | --- |
| Linux AMD64 | `0025cdb8df6b76aa71bc3b0212943a4081e66b87a4613a56bc1b3c2be7fc5ed0` |
| Linux ARM64 | `6062ad0e840ee2cb3d8e00e89bc5447545d9840eebba211a0babdbc4f469d887` |

Five alternating startup samples on native Linux ARM64 used separately built
`internal/sync` test binaries, `GOMAXPROCS=2`, and 20 iterations per sample.
The base was `724704dac3ab4502657a767927276566415e074d`. The Codex setup
fixture included 32 MiB of history.

| Startup benchmark | Base median | Port median | Budget |
| --- | ---: | ---: | ---: |
| Home materialization | 0.663 ms | 0.648 ms | 1 ms |
| Codex cold setup | 19.011 ms | 18.315 ms | 20 ms |
| Codex warm setup | 0.344 ms | 0.374 ms | 1 ms |

macOS signing and runtime, Windows runtime, and a clean product release remain
release gates.
