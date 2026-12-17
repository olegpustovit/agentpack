# Code Mode runtime dependency admission

Evidence for the Windows qualification candidate at
`b4ede5277a8821123c4eeff1cc9b14a5e68119c1`. This is a policy proposal. The
shipping manifest, dependency gate, and wazero default retain their current settings.

## Proposed scope

The modularization plan sets a standard-library and `cc` policy, with separately
named exceptions and measured compile ceilings. If runtime-only Code Mode is
admitted, scope the exception to the one reviewed production Code Mode runtime
manifest's top-level `[dependencies]`. The current gate checks
`rustlibs/codemode/Cargo.toml` and would need to explicitly check the exact
runtime manifest path if the independent workspace becomes the shipping source.
Keep the existing `ap_abi` local-path rule. Approve only these exact registry
specifications, with the runtime lock pinned:

```toml
wasmtime = { version = "=48.0.11", default-features = false, features = ["std", "runtime"] }
wasmtime-wasi = { version = "=48.0.11", default-features = false, features = ["p1"] }
wiggle = { version = "=48.0.11", default-features = false }
tokio = { version = "=1.54.2", default-features = false, features = ["sync"] }
```

The runtime invokes the Wasmtime store and WASI P1 adapter. Its cancellation
implementation uses Wiggle guest memory and Tokio notification. Keep build and
dev dependencies, target-specific overrides, renames, alternate sources and
feature expansion outside this exception. The separate AOT producer remains
qualification/build tooling. Any release use of that producer needs its own
locked, reviewed build-input provenance. Wasmtime's trusted deserialization
uses only embedded producer output. Check both the full target-resolved graph
and the resulting artifact in addition to the direct manifest allowlist.

- Runtime lock SHA-256 `9e22046521a303313fcf7962994f785ba91ce9c80fb443b7f58d71ed2828f39c`
- AOT producer lock SHA-256 `65517211e00b9b60e43d74bb81c34e89c231fd323515b8e15d2ec4a0dd1668be`
- QuickJS input SHA-256 `e2dd9b41060f47705e4a65dfb3600135f67ea30d54d5b0e7a6fd29426fc704ae`

## Effective features and graph

`cargo tree --locked --target <triple> -e normal,no-proc-macro --format '{p} {f}'`
produced identical third-party runtime package and feature sets for the combined
and split builds on every target. Unification enables these effective flags:

| Crate | Effective features |
|---|---|
| Wasmtime | `async, component-model, once_cell, runtime, std, wasmtime-jit-icache-coherence` |
| Wasmtime WASI | `p1, p2` |
| Wiggle | `wasmtime` |
| Tokio | `bytes, default, io-std, io-util, libc, mio, net, rt, rt-multi-thread, socket2, sync, time`, plus `windows-sys` on Windows |

| Target | Combined normal + build packages | Split normal + build packages | Split third-party runtime packages |
|---|---:|---:|---:|
| Linux AMD64 | 172 | 146 | 103 |
| Linux ARM64 | 170 | 144 | 101 |
| Intel macOS | 173 | 146 | 103 |
| Apple Silicon | 171 | 144 | 101 |
| Windows x64 MSVC | 174 | 147 | 104 |

Counts are unique name/version pairs. The first two columns include both
local packages and host proc-macro dependencies. The runtime columns exclude
host proc macros. The split graphs exclude `cranelift-codegen`,
`winch-codegen`, `wasmtime-internal-cranelift`, `wasmtime-internal-winch` and
`wat`. The `wast` crate remains in the host-side Wiggle WITX generation chain.
Runtime Cranelift data structures such as `cranelift-entity` remain allowed
transitives of this exact lock. The linked binary still contains QuickJS and
its JavaScript frontend.

## Build and artifact costs

Linux AMD64, i9-12900K, Rust 1.99.1, two jobs pinned to CPUs 4 and 6, offline
registry sources, separate empty target directories. The split build used the
qualified embedded AOT blobs as inputs. It omits the cost of generating them.
The shipping stub supplies the dependency-minimal build baseline and has no
cell runtime. These cold observations are one pair. The warm-check edit row
is the median of three timestamp touches to the runtime source.

| Observation | Shipping stub | Split runtime | Plan |
|---|---:|---:|---:|
| Clean dev build | 0.14 s | 96.96 s | <10 s |
| Clean dev build peak RSS | 119,828 KiB | 1,019,060 KiB | |
| Warm cached check | 0.02 s | 0.34 s | <1 s |
| Warm leaf edit check | | 0.11 s | <1 s |
| Dev target directory | 1.8 MiB | 829 MiB | |
| Dev library bytes | 416,896 | 10,001,128 | |

The candidate clears the warm-check budget and exceeds the cold-build budget
by 9.7×. The complete independent release also needs its compiler-producing
step. The prior [combined versus split release measurement](aot.md#runtime-only-library-measurement)
found 113.77 s versus 94.27 s cold, 6.54 s versus 6.59 s source-only rebuild,
and 1.6 GiB versus 1.1 GiB target directories. Keep the approved threshold
explicit before any production policy change.

| Release artifact | Bytes | gzip -n -9 bytes | SHA-256 |
|---|---:|---:|---|
| Local shipping stub AMD64 | 4,505,328 | 1,132,050 | `3183d5d0b8038441e58ad96693e55a656d1fc44e4c0d5eb7c571b1807f985452` |
| Qualified split AMD64 | 37,443,808 | 7,894,425 | `7166bdf2b1b5fd11acd4026571e8f8bb0ba3d504718babeb17344dd681461b8e` |
| Qualified split ARM64 | 39,369,056 | 7,854,800 | `80323eb78570211df684b72d924890e74e66bb99899bb91f4862d23007c3924a` |

This is roughly 33 MB more raw and 6.76 MB more gzip bytes than the AMD64
stub, before accounting for any product Wasm fallback or packaging changes.
`nm --defined-only --demangle=rust` found neither Wasmtime compiler entry
points nor Cranelift/Winch codegen or WAT-parser symbols in either exact split
Linux library. The producer's build-script binary provided a positive control
with Cranelift compiler symbols. `readelf -dW` found system-library imports only
on both Linux builds. The locally built shipping stub had neither Wasmtime
nor compiler symbols. Repeat binary checks on the final Windows and signed
macOS assets. This evidence covers the inspected whole libraries, with graph
and feature exclusion as the primary compiler exclusion check.

## Runtime result and decision

Five alternating local Linux AMD64 pairs used the candidate branch MCP fixture
and the qualified split AMD64 library identified above. Both arms used the
same gateway broker with synthetic tools. Cold measured a first cell with an
empty cache. Warm ran after direct Wasm cap and QuickJS cap/OOM checks. These
comparisons use the branch's shipping-engine selection, including its existing
reuse settings.

| Exact gateway cell | Shipping wazero median | Split native median |
|---|---:|---:|
| First return, empty cache | 500.196 ms | 3.979 ms |
| Warm return | 5.341 ms | 1.575 ms |
| Warm tool catalog and two echoes | 5.725 ms | 1.995 ms |

Both engines passed the 64 MiB direct and QuickJS cap checks. The split Rust
fixture also enforced 64 MiB on a Wasm memory with no declared maximum and
verified cancellation while blocked in a WASI host wait. The startup win and
cap parity are evidence for review. A cap win beyond parity has not been
quantified. The plan's zero-allocation requirement for warm library ops still
needs dedicated instrumentation, and these Go benchmark allocation counters
cover the whole cell. The cold compile budget and final target/production ABI
qualification still need resolution before admission.
