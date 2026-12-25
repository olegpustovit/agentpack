# Home-workspace startup performance

The budgets are in [AGENTS.md](../../AGENTS.md). The release workflow checks them on Linux ARM64.
Older measurements are in the Git history of this file.

## Linux ARM64 reference (2026-12-17)

Five batches of 40 iterations in a Colima VM on tmpfs with a 32 MiB history fixture.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 242237, 202145, 192281, 122812, 105913 | 0.192 | <1 |
| `BenchmarkCodexSetup/cold` | 5263825, 4864390, 4678037, 4706106, 4707105 | 4.707 | <20 |
| `BenchmarkCodexSetup/warm` | 119471, 106704, 133573, 141819, 132471 | 0.132 | <1 |

## Reproduce

From `rustlibs/`, cross-build the pinned libraries and the host test binary.
Use the executable for the `ap-host` test target from Cargo's JSON output.

```sh
cargo zigbuild --locked --offline --release --target aarch64-unknown-linux-gnu -p ap_pm -p ap_harness_codex
cargo zigbuild --locked --offline --release --target aarch64-unknown-linux-gnu -p ap-host --tests --message-format=json
```

In Colima, set `AGENTPACK_RUST_PM` and `AGENTPACK_RUST_CODEX` to the matching
release shared libraries and point `AGENTPACK_BENCH_SANDBOX` at a short private
tmpfs directory such as one created by `mktemp -d /dev/shm/wXXXXXX`. Set `HOME`,
`AGENTPACK_HOME`, `AGENTPACK_STAGING_ROOT`, and all harness profile overrides
to separate directories inside it. A short `AGENTPACK_STAGING_ROOT` such as
`$AGENTPACK_BENCH_SANDBOX/s` keeps Codex's Unix control socket path within its
length limit. Run the test binary in that environment.

```sh
"$rust_host_test" --ignored --exact launch::codex::startup::benchmark_startup --nocapture --test-threads=1
```
