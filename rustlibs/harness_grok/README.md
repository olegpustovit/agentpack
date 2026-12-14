# Grok harness ABI 1.2

Grok plans its ACP command, home environment, advertised authentication method,
and Code Mode behavior through operation 14. The host resolves the executable
and workspace, checks and copies credentials, runs the process, and applies
the adapter's decisions to decoded ACP frames.

- Operation 14 accepts four fields. They are the staged home, resolved
  workspace, permission bypass boolean, and Code Mode boolean. Its reply is
  `plan`, the authentication method, `plain` or `code-mode`, the environment
  assignment, and the argument vector. The host frees the owned reply.
- Operation 15 accepts the tool name from a permission request in Code Mode.
  It returns `refuse` for MCP tools outside the `agentpack__` namespace and
  `allow` for requests handled by the host's normal permission rules.
- The new operations advertise bits 13 and 14 (`0x6000`). Existing terminal,
  login, profile and agent-frame operations retain their contracts. The host
  falls back to those operations and its Go policy when the new operations
  are unavailable.

## Release qualification

The release libraries below were built from
`dbf25dd6bd59c56dcf382d173def8eb8422b4e33`. The stdio fixture starts the
planned command with an isolated Grok home, sends a session request, and
exercises the installed callbacks for profile rewriting, authentication,
notification normalization and suppression, and permission refusal. It
passes for plain and Code Mode against ABI 1.2, ABI 1.1 from `f2b6149d`,
checksum-verified published ABI 1.0 from `lib/harness/grok/v0.1.0`, and forced Go.

| Target | ABI 1.2 SHA-256 | Result |
| --- | --- | --- |
| Linux AMD64 | 6326390f76527869e50329676c4efa2b74a10aa3af44b34881a4963dd4532cc6 | Release ABI smoke, Rust release tests, and Grok and registry Go packages passed. |
| Linux ARM64 | 5a0d58521e8df0c65a10dc0142a461b7f1551bb8257194d2c307c4feff373e31 | Release ABI smoke and runtime parity passed on Oracle. |
| macOS ARM64 | c2bd539813d27a1e09f52589ad0b556a9a4c83021f01abb564fcb6e9092ba87b | Release ABI smoke, Rust release tests, strict ad hoc signature verification and runtime parity passed. |
| macOS AMD64 | 01c4aaa7a005be05d6ee16e52a6d189198968198ca3df66ea557f037292e586c | Cross-built on the Mac mini. Intel runtime is pending. |
| Windows AMD64 | 0ba09599beadfed08e1da55ef9f52725c72e22476f9bac4584abb117650273c7 | Release ABI smoke, MSVC Rust release tests and runtime parity passed. |

The repository dependency gate (`cargo run --locked --offline -p ap_gate -- deps`
in `rustlibs`) and harness Clippy passed. Oracle had 87 GiB free before and
after runtime. The Mac mini had 31 GiB free after cleanup. Windows C: had
25.41 GiB before the build and 25.17 GiB after scratch cleanup, above the 8 GiB
reserve. The Intel fixture still needs an approved runtime and the packaged
release still needs Developer ID signing and notarization.

## ARM64 launch setup

Five alternating pairs on Oracle compared `f2b6149d` with ABI 1.1 and
`dbf25dd6` with ABI 1.2. Each pair followed two one-second readings above
75% idle CPU. The final readings were 97.0–98.5%. The benchmark loads the
library before timing, checks the launch contract on each iteration, and
uses the same isolated stored login. Cold setup empties the staged Grok home
between iterations. Warm setup reuses it. Timings exclude subprocess startup.

| Benchmark | Before median | After median | Go allocations before → after |
| --- | ---: | ---: | ---: |
| Cold | 0.211 ms | 0.195 ms | 222 → 170 |
| Warm | 0.557 ms | 0.416 ms | 239 → 187 |

To reproduce, copy `internal/harness/grok/startup_benchmark_test.go` into
the baseline checkout. Build each test binary with
`GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go test -c ./internal/harness/grok`.
On ARM64, set `AGENTPACK_LIB_HARNESS_GROK` to the matching release library and
run with `GOMAXPROCS=2`, `-test.cpu=2`, `-test.run='^$'`,
`-test.bench='^BenchmarkACPLaunchSetup$'` and `-test.benchtime=60x`.
