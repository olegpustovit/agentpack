# Code mode runtime

Go-host procedures below apply to the historical revisions cited with the
measurements. The [Code Mode README](../../rustlibs/codemode/README.md) documents
the Rust release build and test entry points.

The C1 plan named `fastschema/qjs v0.0.8`. Go's module resolver reported an
unknown revision, and the published tags ended at v0.0.6. That version offers
a QuickJS heap limit but mounts a host directory through WASI and does not
expose wazero's hard linear-memory limit. Goja runs script allocations on the
Go heap and offers no per-cell hard cap.
[Upstream tags](https://github.com/fastschema/qjs/tags)
[Upstream v0.0.6 runtime](https://github.com/fastschema/qjs/blob/v0.0.6/runtime.go)

Agentpack pins the MIT-licensed `FourCoreLabs/qjs v0.1.2`, which uses
`wazero v1.9.0` (Apache-2.0) without cgo. Each cell has a fresh QuickJS
instance with a 64 MiB QuickJS allocation limit and a 1,024-page (64 MiB)
wazero linear-memory ceiling. WASI starts with no host filesystem and QuickJS
registers no native host modules. The first cell compiles the module lazily.
Wazero saves compiled code in `$AGENTPACK_HOME/cache/qjs` and shares it across
cells in the gateway process.
[Fork source and license](https://github.com/FourCoreLabs/qjs/tree/v0.1.2)
[Wazero source and license](https://github.com/tetratelabs/wazero/tree/v1.9.0)

One cell goroutine owns the VM and runs pending JavaScript jobs. Tool
goroutines exchange JSON with it, so they can run concurrently without
mutating VM state. They inherit the chat actor and cell cancellation.
Cancelling the cell also interrupts WASM execution and wakes its Go timer
loop. The bridge budgets pending arguments and replies separately at 8 MiB
each. The 64 MiB WASM ceiling covers guest memory. Go runtime overhead, tool
handler allocations, and the shared compiler cache are outside that ceiling.

When a verified Code Mode pin is installed, new gateway processes select the
native QuickJS-NG guest. See [the release build and dependency exception](../../rustlibs/codemode/README.md).
The wazero path described above handles unpinned installations, startup failures
and `AGENTPACK_CODEMODE=off`. Under macOS Hardened Runtime it uses the wazero
interpreter to avoid executing unsigned pages.

## Measurement

Linux amd64, Intel Core i9-12900K, Go 1.27.3, `GOMAXPROCS=2`. Each iteration
creates, runs and tears down a cell. The parallel case resolves two fake
catalog calls with `Promise.all`. These are warm medians of five samples
after discarding each case's first sample.

| Runtime | Return 42 | Two parallel tools | Go bytes allocated per cell |
|---|---:|---:|---:|
| Goja on `b1c86450` | 0.123 ms | 0.334 ms | 60,242 / 100,980 |
| QuickJS with wazero | 9.929 ms | 11.604 ms | 3,018,603 / 3,851,080 |

The first QuickJS cell took 734 ms on an empty compilation cache. The warm
results include WASM instantiation and shutdown. Allocations are cumulative
Go allocations from the benchmark. Launcher setup does not instantiate
wazero.

Run this on the C1 checkout and again after copying
`internal/gateway/mcp/code_bench_test.go` into a separate checkout of the
baseline. Build the pinned cr-sqlite prerequisite in each checkout first.

```sh
make crsqlite
GOMAXPROCS=2 go test ./internal/gateway/mcp -run '^$' \
  -bench '^BenchmarkCodeCell$' -benchtime=250ms -count=6
```

## Apple silicon native cell qualification, December 17, 2026

Apple M1, macOS 27.0.1 arm64, Go 1.27.3 with cgo disabled and GOMAXPROCS=2,
Rust 1.99.1, Wasmtime 48.0.11. The tagged MCP test binary runs the same
broker and prelude with shipping QuickJS on wazero, QuickJS-NG on wazero,
and that same NG image compiled ahead of time in the native dylib. The shared
producer and runtime configuration reserves 4 GiB of virtual address space
per memory. The QuickJS and guest linear-memory limits are both 64 MiB.

[Build and run the paired comparison](../../rustlibs/codemode/bench/README.md#native-apple-silicon-comparison)
with the qualification sources at `ccb25786`. The local dylib SHA-256 was
`cc11c23fc274020acb4508d113a39fe758d2052cf485318e4b7a1be37409fff8`.

Each entry gives the median of five alternating rounds in each of two runs
(first / repeat). Other builds shared this machine. The first run overlapped
compilation of the Rust tests. Cold starts use a fresh process with an empty
cache and include lazy library loading or Wasm compilation. Warm starts
prime the engine, then create, run and close fresh cells for 500 ms per
sample. Growth, the two full memory workloads and the individual allocations
use 30 iterations per sample. The isolated first allocation times the eval
in a fresh VM. The second keeps the first array alive and times just the
failing eval. The direct host refusal repeats a one-page request on a full
memory for 350 ms per sample.

| Workload | Shipping wazero | NG on wazero | NG on Wasmtime |
|---|---:|---:|---:|
| Cold return 42, ms | 420.940 / 438.423 | 270.606 / 267.498 | 23.545 / 12.788 |
| Warm return 42, ms | 6.095 / 5.490 | 5.065 / 5.123 | 1.157 / 1.155 |
| Catalog and two echoes, ms | 5.118 / 7.212 | 7.540 / 5.169 | 1.672 / 1.365 |
| Grow to 64 MiB, µs | 3009.03 / 5189.73 | 2609.19 / 3340.21 | 23.33 / 22.03 |
| Touch 62 MiB, ms | 25.549 / 32.883 | 22.878 / 22.938 | 11.146 / 12.124 |
| Full over-cap cell, ms | 7.431 / 8.582 | 9.484 / 8.236 | 4.536 / 4.426 |
| First 33 MiB, ms | 2.489 / 2.833 | 3.161 / 2.832 | 2.933 / 3.147 |
| Refuse second 33 MiB, µs | 148.61 / 153.00 | 238.48 / 154.12 | 89.69 / 96.19 |
| Direct host page refusal, ns | 3.50 / 2.96 | 2.81 / 2.77 | 478.50 / 483.20 |

**Phase 6 passed.** Wasmtime started cells faster, completed the full
out-of-memory workload sooner and refused the second array faster in both
runs. Its first allocation took 11–18% longer than shipping wazero. The
same-image comparison changed direction on the repeat. A direct page
refusal still crosses purego and looks up the memory export even after the
Rust fast path avoids allocating an error. This host probe is separate from
JavaScript allocation failure. The decision gives priority to complete cells and the actual JavaScript failure
path. The first allocation and direct page probe are diagnostic measurements.

The existing 64 MiB reservation already covered every permitted page.
Wasmtime reserves address space when opening a memory and makes pages
accessible as it grows. A larger reservation can change compiled bounds
checks, but the first typed array still writes fresh pages. In this pinned
version, the pooling option for keeping linear memory resident applies only
on Linux. Comparing these results to the earlier Linux run cannot isolate
the effect of changing the reservation.

All eleven Go qualification cases and six Rust cases passed. The independent
Rust store test grew memory with no module maximum to 1,024 pages and
refused page 1,025. The gateway touched a 62 MiB array, rejected two live
33 MiB arrays, and recovered in a fresh cell. Cancellation interrupted
running code, pending tools and a WASI clock wait (644 µs in the final
fixture run). A separate cell completed its own wait.

The counting allocator measured zero Rust bytes on warm guest calls,
memory operations including direct refusal, cancellation and close. Opening
QuickJS and evaluating a scalar inside the cell also allocated zero Rust
bytes. The sole exception is opening a fresh guest through the ABI, 31
allocations and a tested ceiling of 35,564 bytes. The counter excludes Go
allocations and guest pages.

## Signed-image and touch-ahead experiment

A standalone ad-hoc Hardened Runtime build died with `CODESIGNING / Invalid Page`
when it executed Wasmtime's anonymous copy of the precompiled code. On macOS
the runtime now uses `Module::deserialize_raw` on a 16 KiB aligned immutable
Mach-O `__TEXT,__ap_guest` image and accepts only its embedded code range.
The static fixture passed all six Rust cases with `codesign -s - --options runtime`.
The ad-hoc hardened Go fixture passed both cap tests and sandbox globals on the
wazero interpreter. Ad-hoc signing cannot establish a common Developer ID team
for a hardened Go executable and a separate dylib. The signed dispatch checks
both architectures and their team IDs, timestamps and entitlements.

On the same shared M1, five alternating rounds of 30 iterations per benchmark
used the tagged MCP binary, `GOMAXPROCS=2` and the native pin, with a pre-run of
`TestCodeCellLinearMemoryLimit`. Times below are medians. A temporary Go overlay
allocated and released a 33 MiB typed array immediately after QuickJS startup
in each cell. Growing Wasm memory directly before QuickJS startup had consumed
the allocator's headroom and made the first array fail.

| Workload | Wazero | Native signed image | Native with touch-ahead |
|---|---:|---:|---:|
| First 33 MiB, ms | 2.777 | 3.042 | 1.123 |
| Refuse second 33 MiB, µs | 169.31 | 79.20 | 94.49 |
| Warm return 42, ms | 4.798 | 1.157 | 4.534 |
| Full over-cap cell, ms | 7.901 | 4.597 | 5.553 |

Touch-ahead moved the page cost to every cell, including small ones. The
released guest uses demand paging. Its first allocation was 9.5% slower than
wazero in this run. The signed-image dylib used for these tests had SHA-256
`1e1b1310ca8de1d6513de1c51a421024977c50e96892e11d9401a1df373a813a`.
