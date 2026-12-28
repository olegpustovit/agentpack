#!/usr/bin/env bash
# Run the three recorded launcher budgets on the Linux ARM64 reference host.
set -euo pipefail
[[ $(uname -sm) == 'Linux aarch64' ]] || { echo 'Startup budgets require Linux ARM64.' >&2; exit 1; }
cd "$(dirname "$0")/../rustlibs"
target=$(realpath -m "${CARGO_TARGET_DIR:-target}")
cargo build --locked --release -p ap_pm -p ap_harness_codex --target-dir "$target"
# Compile before relocating the home and cache directories for the benchmark itself.
benchmark=$(cargo test --locked --release -p ap-host --lib --no-run --target-dir "$target" --message-format=json |
    python3 -c 'import json, sys; path, = (m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable") and m["profile"]["test"]); print(path)')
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
"$benchmark" --ignored benchmark_startup --nocapture --test-threads=1 | tee "$sandbox/results"
awk '
    { sub(/^test [^ ]+ \.\.\. /, "") }
    $1 == "BenchmarkMaterializationHome" && $2 < 1000000 { home = 1 }
    $1 == "BenchmarkCodexSetup/cold" && $2 < 20000000 { cold = 1 }
    $1 == "BenchmarkCodexSetup/warm" && $2 < 1000000 { warm = 1 }
    END { exit !(home && cold && warm) }
' "$sandbox/results"
