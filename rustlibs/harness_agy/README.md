# Antigravity harness library

The Go host resolves the executable and workspace, starts subprocesses, owns the
login workspace and credentials, and handles ACP JSON framing. The library
builds terminal and ACP argument vectors, supplies login and sign-in probe plans,
and decides quota notices and prompt steering. Go parses the advertised version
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
arguments or more than 1 MiB of output use the Go path. The Go adapter also
handles missing libraries and unsupported operations. Set
`AGENTPACK_IMPL_HARNESS_AGY=go` to force that path.

`scripts/qualify-release-lib.sh lib/harness/agy/v0.1.0` runs the scoped Go ABI
parity test. It builds and loads a release library by default. To test a packaged
artifact, set `AGENTPACK_TEST_AGY_LIBRARY` to its absolute path. Set
`AGENTPACK_TEST_AGY_LEGACY_LIBRARY` to an ABI 1.0 artifact to replace the
simulated legacy surface with a real library. The test drives the launch, login,
and ACP adapter entry points, verifies a sign-in through a local usage-report
fixture on Unix, and exercises the forced Go rollback.

## Linux qualification

On December 14, 2026, the AMD64 release artifact passed the release ABI smoke
and the scoped parity suite with both the published v0.1.0 Linux AMD64 library
(manifest SHA-256 verified) and the forced Go adapter. The ARM64 release
artifact cross-linked for glibc 2.17. The integrated revision
`d4981fa5782e5bf82772d836950b59a5567eb638` passed the full Antigravity Go
package suite on Linux ARM64, including its parity checks against the
checksum-verified published ABI 1.0 artifact and forced Go. The ARM64 build
SHA-256 was
`5a6c7f1d3c20d1893bde979c32bdfc2c3679b7ab3102c2d1edb803c5f891ad95`.

## macOS and Windows runtime qualification

On December 14, 2026, the Mac mini and Windows runner built the exact
`d4981fa5782e5bf82772d836950b59a5567eb638` harness sources with Rust 1.99.1 in
an offline workspace containing Antigravity, the ABI crate, and the allocator.
The scratch workspace kept the source release profile and used a lockfile for
those crates. The source archive SHA-256 was
`4f44cae50679bce0006070beee84db5df550af73a3c2e4e5d04e22183ec7a046`.

| Target | Candidate SHA-256 | Result |
| --- | --- | --- |
| macOS ARM64 | `58b09396caa731d7db395bed905e02c3560332876734dd7234a02b55e4fae95d` | Rust release tests and the Go package suite passed. The linked artifact passed strict local signature verification. |
| macOS AMD64 | `697afbf9373d30421b9cd6912143301f9dd3cbe5284947808f168fbc209a9f7f` | Cross-built on Apple Silicon. Native runtime remains pending. |
| Windows AMD64 | `84a308a7b11c5eb6ff438f9263bc38b5c65d41485e70461df58b487362d7e5b7` | MSVC Rust release tests and the Go package suite passed. The shell hook fixture and sign-in subprocess fixture require Unix. |

Both native Go suites passed parity with the checksum-verified published ABI
1.0 artifacts and forced Go. Windows had 31.02 GiB free at handoff. Developer
ID signing in the Mac SSH session returned `errSecInternalComponent`. A
Developer ID signed and notarized macOS artifact and a clean product release
remain release gates.

Rust release tests observed zero allocated bytes for the static decisions and
one output-sized allocation for a code-mode ACP launch. Three Go ABI benchmark
samples on Linux AMD64 measured medians of 0.769 µs for prompt steering and
0.847 µs for building the code-mode ACP launch result. Those measurements
include the host-side ABI buffer conversion.

Five alternating samples per revision with `GOMAXPROCS=2` and 20 iterations
per sample compared separately compiled `internal/sync` test binaries against
`3f8ffb210f40821038a54ffb701147a46ec8b4f5`. The Codex setup fixture includes
32 MiB of history. An initial run had dispersed cold results and medians of
68.486 ms at base and 38.923 ms after the port. The repeat isolated the cold
and warm subbenchmarks from the packaged warm fixture. These medians are from
that repeat and a separate home-materialization run on Linux AMD64.

| Startup benchmark | Base | Port | ARM64 reference budget |
| --- | ---: | ---: | ---: |
| Home materialization | 0.349 ms | 0.341 ms | 1 ms |
| Codex cold setup | 13.699 ms | 12.280 ms | 20 ms |
| Codex warm setup | 0.151 ms | 0.156 ms | 1 ms |
