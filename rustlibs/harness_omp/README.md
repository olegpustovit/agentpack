# Oh My Pi harness library

The Go host resolves the executable, staging bundle and optional settings file.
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
falls back to Go as does an unavailable library or unsupported operation. Set
`AGENTPACK_IMPL_HARNESS_OMP=go` to force the Go adapter.

## Linux qualification

On December 14, 2026, the AMD64 and ARM64 glibc 2.17 release artifacts passed
the ABI smoke and OMP parity suite on their native architectures. The same
fixtures pass with the published v0.1.0 artifacts after verifying their manifest
hashes, and with forced Go. Rust release tests measure zero allocated bytes for
static decisions and a single, exactly sized allocation for launch.

| Release artifact | SHA-256 |
| --- | --- |
| Linux AMD64 | `d2c69e7c229159d50b2b053dda33c6c0ba2fad645972cdd0b0ed0bdaa4d92ef1` |
| Linux ARM64 | `176862aae788db17da71841e9203288120a5295c906e32a23074a193ca7fecdb` |

`scripts/qualify-release-lib.sh lib/harness/omp/v0.1.0` runs the scoped launch,
login, and both steering parity tests. By default the tests build a release
library locally. `AGENTPACK_TEST_OMP_LIBRARY` selects an absolute artifact
path. `AGENTPACK_TEST_OMP_LEGACY_LIBRARY` selects a published legacy artifact
in place of simulated legacy operations.

Five alternating startup samples on native Linux ARM64 used separately built
`internal/sync` binaries at `GOMAXPROCS=2` and 20 iterations per sample. The
base was `d4981fa5782e5bf82772d836950b59a5567eb638` and the Codex setup
fixture included 32 MiB of history.

| Startup benchmark | Base median | Port median | Budget |
| --- | ---: | ---: | ---: |
| Home materialization | 0.636 ms | 0.647 ms | 1 ms |
| Codex cold setup | 19.161 ms | 19.182 ms | 20 ms |
| Codex warm setup | 0.386 ms | 0.332 ms | 1 ms |

macOS signing and runtime, Windows runtime, and a clean product release remain
release gates.
