# Code Mode

The release library comes from `runtime/Cargo.toml`. Its independent workspace
keeps the Wasmtime build out of the host and the other libraries. The small
outer workspace crate is a zero-capability ABI fixture. The gateway rejects
that fixture and accepts a verified release with guest capability bit 0.

Build one release asset from the repository root with
`scripts/build-release-lib.sh codemode darwin arm64 .build/release`. The script
runs the locked AOT producer for the target before compiling the runtime.
Only the embedded output of that local producer is trusted. The runtime has
no compiler. On macOS, the loader executes the immutable image directly in
the signed Mach-O `__TEXT` segment so Hardened Runtime can validate its pages.
The host owns tool dispatch and cancellation. The [paired measurements](../../docs/research/code-mode-runtime.md)
cover memory limits, pre-touching and engine selection.

## Wasmtime AOT dependency exception

`cargo run -p ap_gate -- deps` permits the four exact runtime dependency
specifications in `runtime/Cargo.toml`. Wasmtime 48.0.11 runs the guest,
wasmtime-wasi 48.0.11 implements Preview 1, and Wiggle 48.0.11 and Tokio 1.54.2
support interruptible clock waits. The separate `qualification/Cargo.toml`
producer uses Cranelift at build time. Both graphs have independent lockfiles.
The [dependency inventory](bench/dependency-admission.md) records effective
features and the [target notice collector](bench/notices.py) reads the runtime graph.

On December 17, 2026 the shared Apple M1 with Rust 1.99.1 and four build jobs
took 95.14 s for a clean debug runtime and 124.98 s for clean release, with
registry sources cached and the AOT input already built. The one-time producer
release build took 135 s. Cached runtime checks took 0.36 s and 0.60 s.
`bench/compile-budget.py` enforces 115 s debug and 150 s release wall-clock
ceilings on the idle reference machine. Both limits may only decrease.
Two subsequent runs on the busy shared machine failed the debug gate at
206.76 s and 135.70 s. Each stopped before release compilation. The clean
measurements above preceded the macOS in-place mapping change.

From `rustlibs/codemode/runtime` on the reference machine, run

~~~sh
export AP_CODEMODE_AOT_DIR="$PWD/target/aot"
mkdir -p "$AP_CODEMODE_AOT_DIR"
cargo run --locked --release --manifest-path ../qualification/Cargo.toml -- \
  aarch64-apple-darwin "$AP_CODEMODE_AOT_DIR"
cargo fetch --locked
python3 -B ../bench/compile-budget.py
~~~

For the edit loop, keep the same producer output, run `cargo check -p ap_codemode_runtime`,
then `cargo t -p ap_codemode_runtime fresh_guest_and_memory_cap`.
Run the guest tests with `cargo test --locked --release --lib`. Run
`cargo test --locked --release --lib -- --ignored --exact tests::allocations::warm_allocations --test-threads=1 --show-output`
alone for the process-wide allocator. The sole allocation exception is
`guest_open`, which creates a fresh Store and instance per cell. Its ceiling
is 35,564 Rust bytes. The ABI call, memory operations, cancel and close measure
zero bytes on repeat.
