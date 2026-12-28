# Home-workspace startup performance

The budgets are in [AGENTS.md](../../AGENTS.md). The release workflow checks them on Linux ARM64.
Older measurements are in the Git history of this file.

## Managed staging fixture on macOS ARM64 (2026-12-28)

Two debug-profile runs at Agentpack `3a040f7f` measured the first verified managed
staging at 166.253 and 333.875 ms. The median of five warm preparations in each
run was 1.218 and 3.242 ms, respectively. The fixture uses one pinned package,
authored guidance, a hook and MCP definitions. The Linux ARM64 release benchmark
below uses a different workload and still needs to run for release qualification.

From `rustlibs/`, build the matching PM library with `cargo build --locked -p ap_pm`.
Run the fixture with the `autocode` feature on macOS.

```sh
AGENTPACK_RUST_PM="$PWD/target/debug/libap_pm.dylib" \
  cargo test --locked -p ap-host --lib --features autocode \
  managed_staging_reuses_a_verified_snapshot_and_keeps_its_lease -- --nocapture
```

## Pre-split baseline (2026-12-28)

Agentpack `5ba149a4` with pxui `e061d76`, built natively in release mode with
Rust 1.100.0 on a Linux ARM64 VM with two Neoverse-N1 vCPUs. The test ran five
batches of 40 iterations on tmpfs with the 32 MiB history fixture. Other builds
were active on the VM. One attempt stopped on a staging lock during the cold
batch. The table records the first complete run in a fresh sandbox.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 336372, 423502, 373173, 332658, 208647 | 0.336 | <1 |
| `BenchmarkCodexSetup/cold` | 13844608, 9637712, 9034968, 11449392, 7836960 | 9.638 | <20 |
| `BenchmarkCodexSetup/warm` | 225063, 232195, 228277, 224188, 216524 | 0.225 | <1 |

## Linux ARM64 reference (2026-12-17)

Five batches of 40 iterations in a Colima VM on tmpfs with a 32 MiB history fixture.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 242237, 202145, 192281, 122812, 105913 | 0.192 | <1 |
| `BenchmarkCodexSetup/cold` | 5263825, 4864390, 4678037, 4706106, 4707105 | 4.707 | <20 |
| `BenchmarkCodexSetup/warm` | 119471, 106704, 133573, 141819, 132471 | 0.132 | <1 |

## Reproduce

Build the package manager, Codex harness, and launcher tests from the same source
revision. On a native Linux ARM64 host, run the following in Bash from `rustlibs/`.

```sh
cargo build --locked --offline --release -j 3 -p ap_pm -p ap_harness_codex
rust_host_test=$(cargo test --locked --offline --release -j 3 -p ap-host --lib --no-run --message-format=json |
  python3 -c 'import json, sys; print(next(m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable") and m["profile"]["test"]))')
```

For the original `5ba149a4` baseline, extract that commit and its pxui pin
`e061d76` into a disposable checkout, with pxui under `pxui/`. Use `--bin ap-host`
in place of `--lib` for that revision. To cross-build from macOS, use `cargo
zigbuild --target aarch64-unknown-linux-gnu` for the libraries and host test
target, then run them in a Linux ARM64 VM.

Run the test with an isolated home and matching release shared libraries. The
short staging path keeps Codex's generated home on tmpfs while satisfying the
Unix control socket path limit.

```sh
(
set -euo pipefail
target=$(realpath -m "${CARGO_TARGET_DIR:-$PWD/target}")
sandbox=$(mktemp -d /dev/shm/wXXXXXX)
trap 'rm -rf "$sandbox"' EXIT
mkdir -m 700 "$sandbox/s"
export AGENTPACK_BENCH_SANDBOX="$sandbox" AGENTPACK_STAGING_ROOT="$sandbox/s"
for key in HOME USERPROFILE APPDATA LOCALAPPDATA AGENTPACK_HOME AGENTPACK_TEST_HOME \
  CODEX_HOME CLAUDE_CONFIG_DIR CURSOR_CONFIG_DIR GROK_HOME OPENCODE_CONFIG_DIR OPENCODE_DATA_DIR \
  GEMINI_CLI_HOME PI_CONFIG_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME XDG_RUNTIME_DIR; do
  mkdir -m 700 "$sandbox/$key"
  export "$key=$sandbox/$key"
done
export TMPDIR="$sandbox" TS_SOCKET="$sandbox/no-tailscale" AGENTPACK_ACTIVE_PROBES=0
export AGENTPACK_RUST_PM="$target/release/libap_pm.so"
export AGENTPACK_RUST_CODEX="$target/release/libap_harness_codex.so"
"$rust_host_test" --ignored --exact launch::codex::startup::benchmark_startup --nocapture --test-threads=1
)
```
