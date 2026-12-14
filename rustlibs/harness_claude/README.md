# Claude adapter qualification

The ABI 1.1 candidate was built from 480ee9ae0c8f5cb592c6a9c9f1b896ef7e59c11c,
integrated as f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f. Terminal argv planning,
login, auth status and logout, ACP environment, tool filtering and plugin
selection ran through the candidate. The same fixtures ran with the published
ABI 1.0 library and with forced Go. All five published SHA-256 values matched
the manifest for lib/harness/claude/v0.1.0.

| Target | Candidate SHA-256 | Qualification |
| --- | --- | --- |
| Linux AMD64 | 35a5ff7db45f7f8300cd429214dfff1abed1d6cceb38a0ed5b66e42c8a202580 | Release ABI smoke, Rust release tests, Go parity and full Claude and registry packages passed. |
| Linux ARM64 | d19bcdc6dc3b8004456bf3e3e86cc9b6aa124406b561d7b95e64fb254cf73b1b | Release ABI smoke and Go parity passed on Oracle. |
| macOS ARM64 | 538e05f6a73b9a0d3a722593ece511e0644a3c2f86fc4505afebbc1cd4c91d6e | Release ABI smoke, Rust release tests, Go parity and strict ad hoc signature verification passed. |
| macOS AMD64 | 1154a9ba2550abd16f69c95c888f9128c43b8db918f111fa50b3fc57a96e20b0 | Cross-built on the Mac mini. Runtime awaits an Intel runner or Rosetta. |
| Windows AMD64 | 4d139b4882cd66827c3e05bcd63ea94bfdb2d7bc3c24769f3f596f8dfa26f9a7 | Release ABI smoke, MSVC Rust release tests and Go parity passed. |

Linux used the release build script. The desktop builds used Rust 1.99.1 and an
offline source subset for Claude, Codex, the ABI crate and allocator with the
source release profile. Source archive SHA-256
f1a16a1616676c8db9247dd517ec5ce8526cb641a3479fac45990ac6b57f8dd7.
The Mac had 30 GiB free before and after the runs. Windows had 22.63 GiB before
and 22.42 GiB after, above the 8 GiB reserve. Oracle had 88 GiB during Claude
parity. These fixtures used isolated homes and simulated CLI login and ACP.
Developer ID signing and notarization are release gates.

## Terminal session lifecycle, ABI 1.2

Operation 10 (capability mask `0x200`) takes no inputs. It returns the
terminal resume flag and hook timeout in seconds, followed by NUL-separated
event, matcher, and state triples. The host appends the opaque native session
ID to the resume flag. It adds the state hooks to the launch's settings and
keeps the existing hooks. The host also quotes the executable and worker
session ID and handles the state report. The recipe itself needs neither
session ID. ABI 1.1, ABI 1.0, and forced Go use the host's fallback recipe.

| Target | ABI 1.2 SHA-256 from 4aec1b8c952b9bbaa5ecc068e4933b107dc19cc9 | Result |
| --- | --- | --- |
| Linux AMD64 | df808d36a62d2e47b520a3594233569000a9de08ac04267f71595740e55bd1ec | Release ABI smoke, Rust release tests, and Claude and registry Go packages passed. |
| Linux ARM64 | 36693452750203c85c1705c298ec381d4ae34b5f55c67c81e62ea0eb4cabd811 | Release ABI smoke and parity passed on Oracle. |
| macOS ARM64 | c3510f71a20397b706c9ecd982d7b732883a6014d16f12f878b41a75575430d8 | Release ABI smoke, Rust release tests, runtime parity and strict ad hoc signature verification passed. |
| macOS AMD64 | 231ca12bfd50b9704ef98650bbb6135cccda6584085740e772b80e6e3c2df97d | Cross-built on the Mac mini. Intel runtime is pending. |
| Windows AMD64 | 83914806ecc653a0336f57318dab2b4d506fc8afbd5045ab1d282d5ceca7a124 | Release ABI smoke, MSVC Rust release tests and launch-settings parity passed. Executing the shell hook fixture requires Unix. |

Each runtime compared the release candidate with ABI 1.1, manifest-verified
published ABI 1.0 from `lib/harness/claude/v0.1.0`, and forced Go. The
fixture checks restart argv, preservation of authored hooks and staged settings,
and the argument vector the four Unix hooks send to an isolated reporter.
`TestTerminalAgentStateReachesSessionRow` passed on Linux AMD64. The
repository dependency gate (`cargo run --locked --offline -p ap_gate -- deps`
in `rustlibs`) passed. Strict Clippy reported the same `collapsible_if` in
plugin planning on the baseline and the candidate.

Oracle had 87 GiB free before runtime and after scratch cleanup, the Mac mini
had 29 GiB free, and Windows C: had 19.35 GiB before the build and 19.49 GiB
after cleanup. The signed and notarized release and hosted Intel runtime remain
open.

### Paired ARM64 terminal setup

Five alternating pairs on Oracle compared `5076ff11` with the ABI 1.1 release
build and `4aec1b8c` with ABI 1.2. The final pre-pair idle readings were
92.5–98.5%. Cold setup used newly staged settings each time. Warm setup kept
the staged settings. Both timings include resume arguments and hook rendering
and exclude staging and subprocess startup. The fifth pair had timing spikes
in both binaries and remains in the medians.

| Benchmark | Before median | After median | Go allocations before → after |
| --- | ---: | ---: | ---: |
| Cold | 114.9 µs | 125.2 µs | 170 → 193 |
| Warm | 71.7 µs | 78.4 µs | 170 → 193 |

The host now reads the recipe once when the worker assembles resume argv and
once when the launcher adds hooks. The Rust operation allocates zero bytes.
To reproduce, copy `internal/harness/claude/startup_benchmark_test.go` into
the baseline and build each fixture with
`GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go test -c ./internal/harness/claude`.
Set `AGENTPACK_LIB_HARNESS_CLAUDE` to the matching release library and run
on ARM64 with `GOMAXPROCS=2`, `-test.cpu=2`, `-test.run='^$'`,
`-test.bench='^BenchmarkTerminalSessionSetup$'` and `-test.benchtime=60x`.
