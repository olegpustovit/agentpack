# Code Mode leaf build and Rust allocation budget

Measured on Linux AMD64 with Rust 1.99.1, offline registry sources and two
jobs on an i9-12900K. The prior 96.96 s measurement already excluded AOT
production. Moving it outside the runtime build removes duplicate runtime
compilation from preparation and keeps compiler work off regular leaf edits.
It cannot remove the cost of compiling Wasmtime and WASI themselves.

The locked AOT producer now builds a host executable with Wasmtime Cranelift
and the WAT frontend. It targets the requested guest architecture and uses
the same embedded Wasm, clock fixture and engine configuration. The release
builder invokes it locally and records input and output hashes. The runtime
build only copies the generated artifacts. Retain the checked provenance
when reusing artifacts from a trusted local build.

| Build or operation | Wall time | Peak RSS |
|---|---:|---:|
| Clean standalone AOT producer, release | 119.86 s | 2,037,228 KiB |
| Run prepared producer for both modules | 0.69 s | 45,280 KiB |
| Empty-cache runtime dev build, original profile | 98.53 s | 1,015,604 KiB |
| Empty-cache runtime dev build, leaf dev opt-level 0 | 81.81 s | 1,020,332 KiB |
| Empty-cache runtime dev build, leaf dev opt-level 0 | 81.81 s | 1,020,332 KiB |
| Empty-cache runtime dev build, all crates unoptimized, experiment only | 54.43 s | 976,448 KiB |
| Clean runtime leaf with prebuilt dependencies, original profile | 10.26 s | 437,448 KiB |
| Clean runtime leaf with prebuilt dependencies, leaf dev opt-level 0 | 1.80 s median | 370,020 KiB median |

The committed leaf override still leaves 71.81 s above the 10 s budget on an
empty cache. The three leaf-only measurements with the proposed profile were 1.78, 1.80
and 1.82 s. Cargo rebuilt only the runtime leaf. The dev override applies to
that crate alone. Release profiles stay as before. Empty-cache observations
are single runs. Cargo's original-profile timings show 21.82 s for
Wasmtime-WASI, 20.84 s for Wasmtime, 15.20 s for the longest wasmparser unit,
8.03 s for the runtime leaf and 7.79 s for Tokio. With the leaf override, Wasmtime-WASI and Wasmtime
still took 19.66 s and 17.95 s, respectively. In the all-unoptimized
experiment, Wasmtime-WASI alone took 10.48 s. Individual units overlap.
The producer's largest units were the binary link and codegen at 49.86 s
and Cranelift codegen compilation at 45.50 s. Keep the 10 s clean budget
open for an empty dependency cache.

On Linux AMD64, the split producer reproduced the two previously qualified
artifacts byte-for-byte:

- `qjs.cwasm` SHA-256 `e43ed1a744f8dd5cbe12e7c66a9dccade031df9168691677d4d11b4f6043cb35`
- `wasi_wait.cwasm` SHA-256 `f41d764466f539ff3d9b68855a4b48bb52c0b04650c7e13e13dc034e5c4d0b53`

## Rust allocation counts

Run the runtime test binary alone with
`tests::allocations::warm_allocations --exact --ignored --nocapture --test-threads=1`.
The counter surrounds synthetic scalar operations after warming the engine
and prelinked imports. There are 20 iterations per sample. It measures
Rust's global allocator, excluding guest linear memory, C allocations and
Go broker allocations.

| Operation | Rust allocations per op | Rust bytes per op |
|---|---:|---:|
| Complete fresh cell with warm engine and imports | 29 | 35,524 |
| New store | 12 | 2,680 |
| Instantiate in fresh store | 17 | 32,844 |
| Open QuickJS in that instance | 0 | 0 |
| First scalar eval within that cell | 0 | 0 |
| Repeated scalar eval in the same live cell | 0 | 0 |

The test asserts zero allocations on repeated scalar evaluation. Cell creation
still allocates. The probe preserves fresh stores and instances across cells.
The independent memory cap, cancellation during a WASI host wait, and Go
broker fixtures continue to exercise the qualification runtime.

The rebuilt Linux AMD64 bundle at source commit `0a769f0ca04cfc94c119028aa94b6899ccbf4bff`
passed five Rust and eleven Go MCP cases, plus the separate allocation probe.
The library SHA-256 is
`3099f5847cf9b1af50a576c6e0fba3473c4828cfba562874246f154769408be7`.
The Linux-only measurements leave Windows and macOS qualification open.
