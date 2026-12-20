# Native Code Mode qualification

Run the Go-host comparisons and the archived qualification wrappers from the
pre-cutover checkout `cd114a0b`. The [Code Mode README](../README.md) documents the
current Rust release build and guest tests.

The standalone `codemode/qualification` crate builds a research
`libap_codemode` that runs the pinned QuickJS-NG
`-Os` image from the [QuickJS-NG guest](../guest/README.md). Wasmtime
48.0.11 compiles it ahead of time at library build time. The native code is
embedded in the resulting library and never loaded from a writable cache.
A library build uses the same pinned runtime and compiler version. An engine
version change requires regenerating the native code.

Each probe creates one fresh Wasm Store, instance, linear memory, and QuickJS
runtime. The image declares a 1,024-page maximum and the Store independently
carries a 64 MiB maximum. The Store-limit test uses a memory with no declared
maximum and still rejects the 1,025th page. The production image test reaches
exactly 1,024 pages, rejects the next page, and verifies that the memory size
is unchanged after rejection. A separate QuickJS heap limit stays at 64 MiB.
The 62 MiB typed-array fixture touches a byte per 4 KiB, and the two live
33 MiB arrays produce a QuickJS out-of-memory error. A fresh cell runs after
the error. This measures the guest arena regardless of the host's mappings,
allocator, native stack, or RSS. The earlier native child used a process-wide
limit and failed the 62 MiB fixture at a 64 MiB process limit.

The research library exports a fixed fixture entry point and the guest ABI
used by the Go test harness. The WASI context has no inherited arguments, environment
or preopened directories. QuickJS native modules are disabled. The standalone Rust broker accepts only the fixed echo fixture. It loads the gateway's
JavaScript prelude and sends two integer calls through the Wasm host proxy in
each of two live Stores. It verifies lazy discovery, reverse-order replies,
reply identity, and isolation even when both Stores use the same call IDs.
The Rust broker implements the fixture. The Go gateway continues to own
production actor scoping and tool execution. Additional tests cover fresh
globals, rejection of `qjs:std`, and an epoch check where only the marked
Store aborts. The default gateway and release builds continue to use wazero.

## Run the qualification

From the repository root on Linux, use the repository Rust and Go toolchains
and Python 3.10 or later. Give each checkout its own target directory.

```sh
mkdir -p .build
release=rustlibs/codemode/bench/release.py
rustup run 1.99.1 python3 -B "$release" prepare linux/amd64 .build/codemode-lane .build/codemode-target
python3 rustlibs/codemode/bench/aot.py .build/codemode-lane/mcp.test .build/codemode-lane/libap_codemode-linux_amd64.so
```

The driver compares both wazero images and the native library on the same
engine-only fixture. Each iteration starts a fresh guest, evaluates `42` and
closes it. Each cold sample uses a fresh process. Wazero starts with an empty
compilation cache and includes compilation. Native AOT includes dynamic library
loading, deserializing the trusted code and linking imports. Warm samples prime
each variant in its own process. The driver alternates order over five samples
and reports median and range. The Go prelude, actor-mediated tool dispatch,
promise bridge, and gateway startup are outside these timings.

## Earlier Linux AMD64 engine-only results

December 14, 2026 on Intel Core i9-12900K, Go 1.27.3 and Rust 1.99.1, with
CPU affinity 4,6 and GOMAXPROCS=2 for Go. Medians in ms with range in
parentheses.

| Engine-only path | First cell | Warm cell |
|---|---:|---:|
| Wazero shipping image | 414.927 (409.640–459.029) | 1.349 (1.332–1.398) |
| Wazero QuickJS-NG `-Os` | 262.898 (257.730–289.260) | 1.614 (1.602–2.160) |
| Native AOT QuickJS-NG `-Os` | 2.058 (1.968–2.216) | 0.262 (0.257–0.289) |

The fixed cap, near-cap allocation, OOM, and recovery probes passed through
the shared-library ABI. Four concurrent Go callers using purego also passed
the synthetic bridge fixture. These results establish engine startup improvement
and same-ceiling enforcement in a native library. They leave the full-cell
performance gate open.

## Earlier Linux ARM64 engine-only results

December 14, 2026 on Neoverse N1, Linux 6.8.0-1067-oracle, Go 1.27.3 and Rust
1.99.1. The native library was cross-built with the repository's Zig toolchain
for Linux ARM64 and executed on Oracle. Five alternating samples. Medians in
ms with range in parentheses.

| Engine-only path | First cell | Warm cell |
|---|---:|---:|
| Wazero shipping image | 904.086 (865.345–955.065) | 2.795 (2.758–2.858) |
| Wazero QuickJS-NG `-Os` | 524.472 (515.589–527.925) | 3.223 (3.167–3.312) |
| Native AOT QuickJS-NG `-Os` | 14.108 (13.141–16.417) | 0.735 (0.724–0.762) |

The shared-library probes also passed on ARM64, including the two-cell bridge
and cap recovery.

## Exact gateway cell benchmark

The `codemode_aot` Go test build can load the native qualification library on
Linux and macOS (AMD64 and ARM64) and Windows (AMD64). It runs the same `codeCell.run`, prelude, tool catalog,
actor-scoped broker, queue budgets and promise pump as the wazero variants. The
Rust side provides only the guest instance, exports, memory and context
interruption. The Go test loader is absent from the gateway executable.

Each cell owns its runtime and native Store. The Rust callback passes a borrowed
Wasm caller scope to Go for synchronous reentry, and the native memory API
copies bytes within the checked guest bounds. The Go owner waits for cancellation
to finish before freeing the native handles. Cancellation marks that cell and
advances the shared engine epoch. Unmarked cells continue. Go tool callbacks
keep the same cell context and cancel when the cell terminates.

Build the shipped control from `d512ec15`. Build the selectable test binary
from this checkout with `go test -tags codemode_aot -c`. Build the native library
as above, then run `reuse.sh SHIPPED_TEST SELECTABLE_TEST NATIVE_LIBRARY` from
the MCP package directory or a scratch directory with its `testdata`. The
script runs all MCP suites and measures the exact `codeCell.run` workloads.
Native loading, binding and AOT deserialization occur inside the first timed
cell. The native library's prepared code is embedded, so it has no separate
prepared-disk lane. The three wazero controls also run from a seeded disk cache.

The following timing captures predate the WASI wait adapter and workspace
split. Linux AMD64 exact-cell medians in ms, five alternating samples on CPU affinity
4,6. The four MCP suites passed.

| Cell | Shipped | Shipping with reuse | Wazero QuickJS-NG | Native AOT QuickJS-NG |
|---|---:|---:|---:|---:|
| First return, empty cache | 443.718 | 447.920 | 289.954 | 3.647 |
| First return, prepared disk cache | 55.036 | 52.397 | 34.775 | — |
| Warm return | 5.637 | 4.561 | 4.700 | 1.355 |
| Warm catalog and two echoes | 6.526 | 4.814 | 5.216 | 1.657 |

AMD64 empty-cache QuickJS-NG samples ranged from 271.105 to 2236.624 ms.
Native samples ranged from 3.473 to 11.410 ms.

Linux ARM64 exact-cell medians in ms on Oracle, five alternating samples.
All four MCP suites passed, including the native ABI reentry test.

| Cell | Shipped | Shipping with reuse | Wazero QuickJS-NG | Native AOT QuickJS-NG |
|---|---:|---:|---:|---:|
| First return, empty cache | 876.864 | 872.270 | 523.063 | 23.872 |
| First return, prepared disk cache | 111.062 | 109.666 | 72.166 | — |
| Warm return | 11.237 | 8.459 | 8.756 | 3.070 |
| Warm catalog and two echoes | 11.985 | 9.259 | 9.470 | 3.629 |

ARM64 empty-cache QuickJS-NG samples ranged from 522.769 to 533.127 ms.
Native samples ranged from 21.412 to 25.142 ms. The focused AMD64 Go race run
passed same-export callback reentry, the 64 MiB direct and JavaScript cap
checks, actor isolation, timers, interruption during running JavaScript,
and cancellation of pending nested tools. A final test-only teardown guard
clears the native handle before freeing the Store. Its closed-memory regression
passed the focused AMD64 race rerun after these timing captures.

The native binary SHA-256 values for the exact-cell measurements were
`56a679f0d93f64f4441dc686b861433e4ad4b669ed79b9c6d3348b0eed65e614` on AMD64 and
`b723287e39d6b7760b5a6aa3c3e7061d7afd32f1d60ad14d3e097b6024e89c7b` on ARM64.

## Cancellable WASI waits

The synchronous WASI linker still supplies the stock imports. The one override
runs the same generated Preview 1 `poll_oneoff` ABI and future, racing that
future against the cell's cancellation signal on the WASI Tokio runtime. The
WASI context disables blocking sleeps on the calling thread. Cancellation drops
the pending future and unwinds the host call before Go can release either
native handle. CPU-bound Wasm still checks the same cell's cancellation flag
at the next epoch. Other cells keep their own WASI and cancellation state.
The adapter uses Wasmtime's generated entry point, so repeat the host-wait
fixture when changing the pinned Wasmtime version.

A checked-in one-page Wasm clock fixture imports the same host function as
QuickJS and verifies the returned clock event. The test waits until two
independent Stores have polled their timers, invokes the same cancel ABI as the
Go broker, and checks that only the three-second wait aborts. The other timer
completes and a fresh cell can wait again. The fixture never enables QuickJS
native modules or changes the real broker's tool or actor scope.

Measured December 14, 2026. Times are single observations from invoking the
cancel ABI to return from the interrupted call. The other wait completed
normally in every run.

| Target | WASI cancellation | Runtime checks |
|---|---:|---|
| Linux AMD64 | 62.0 µs (dev profile) | Five Rust fixtures, full native MCP suite, focused Go race run |
| Linux ARM64 | 54.7 µs (release) | Five Rust fixtures and full native MCP suite on Oracle |
| macOS ARM64 | 184.4 µs (release) | Five Rust fixtures and seven native MCP checks on macOS 27.0.1 |
| macOS AMD64 | — | Native dylib and Go tests cross-built |
| Windows AMD64 | 214.8 µs (release) | Five Rust fixtures and ten MCP checks through the MSVC DLL |

The Mac smoke covered callback reentry, the 64 MiB direct and JavaScript cap
checks, timers, sandbox globals, actor scope, and cancellation of a pending
synthetic tool. It used the cross-built dylib in scratch with its existing
signature. Developer ID signing and hardened-app behavior remain release
checks. The Linux and Mac scratch directories were removed after use.

| Qualification library | SHA-256 |
|---|---|
| Linux AMD64 | `1d80c156011025914527e9ec2d6a4f6ddd316be643c2eb9b6dcd55d59b525d85` |
| Linux ARM64 | `bdd6bdb9d7b2438845645c91a3ec333daf6bd50f2f6ad3e0f291bd87acadea1e` |
| macOS ARM64 | `5be4f81938a322cb891087e019627a912893e9890ad3cea9aa65c3334036ddc2` |
| macOS AMD64 | `fda8eda40004ef48c5bd30dde75fdf7290c9193c1eda0ee784b8c351c034bea7` |
| Windows AMD64 | `c4a4614abe04bc443c5314016a638257d151340e436183778d63ef2001177810` |

The post-change AMD64 rerun used the same five alternating exact gateway
samples, Go 1.27.3, Rust 1.99.1 and CPU affinity 4,6. All four MCP suites passed.
Medians in ms, with the native range shown in parentheses.

| Cell | Shipped | Shipping with reuse | Wazero QuickJS-NG | Native AOT QuickJS-NG |
|---|---:|---:|---:|---:|
| First return, empty cache | 444.499 | 450.827 | 276.704 | 3.892 (3.794–14.802) |
| First return, prepared disk cache | 52.714 | 51.657 | 35.358 | — |
| Warm return | 5.737 | 4.231 | 4.635 | 1.329 (1.310–1.797) |
| Warm catalog and two echoes | 6.763 | 4.635 | 4.934 | 1.598 (1.587–1.707) |

## Dependency and artifact boundary

The research crate has its own manifest and lock. The shipped workspace's lock
is byte-identical to the integrated Wasm baseline. The shipped `ap_codemode`
resolves only `ap_abi` and `ap_mem` and passes `ap_gate deps` unchanged. The
release script excludes this crate and the production gateway lacks the test
loader.

Keep this boundary for qualification and keep wazero as the production
engine. Any production proposal should be a separately reviewed Code Mode
component with a target-pinned artifact, an explicit dependency decision and
measured build-cost ceiling. The AOT compiler belongs only on the build side.
The runtime side still pulls the Wasmtime store, WASI P1 and its P2 support, and
the existing Tokio and Wiggle dependencies. An approval for a Wasm runtime
alone would leave most of this graph unreviewed.

The embedded guest SHA-256 is
`e2dd9b41060f47705e4a65dfb3600135f67ea30d54d5b0e7a6fd29426fc704ae`.
The existing archives and DMG already include the binding, QuickJS-NG,
wasi-libc, and compiler-rt texts from the [guest directory](../guest).
They carry no notices for a Wasmtime-based library. The runtime dependency
inventory can be reproduced for each release target with the pinned lock.

```sh
cargo tree --locked --manifest-path rustlibs/codemode/runtime/Cargo.toml \
  --target aarch64-apple-darwin -e normal,no-proc-macro --prefix none --format '{p} | {l}' |
  sed 's/ [(][*][)]$//' | sort -u
```

Across the five release targets, this resolves roughly 100 third-party
runtime crates per target before linker elimination. Examples include
Wasmtime's Apache-2.0 with LLVM exception, Tokio's MIT text, Unicode-3.0 data,
`encoding_rs`'s BSD-3-Clause conjunct, and `foldhash`'s Zlib text. Six Wasmtime
family crates lack a separately named notice at their registry source root
(`cranelift-bitset`, `pulley-interpreter`, `wasmtime-internal-component-util`,
`wasmtime-internal-core`, `wasmtime-internal-jit-icache-coherence`, and
`wasmtime-wasi-io`). A release needs a pinned upstream attribution mapping for
those crates and a per-target notice bundle tied to the shipped binary and
manifest. Check the standalone archive and app installer with that bundle.
Record the build-only graph with the build provenance, including the
Cranelift compiler and the test fixture's WAT parser.

## Remaining platform and release gates

The test loader cross-builds for both Mac architectures and Windows AMD64.
The released Windows toolchain is MSVC and the shipped Mac app uses the
hardened runtime. The research DLL passed on Windows. Repeat its runtime
checks with the packaged DLL. Run the same suite from the Developer ID signed Mac
app on Intel and Apple Silicon. Wasmtime's executable mappings and native
trap handlers run in the Go process, so verify them under the actual package
signature and policy, including OOM recovery and a subsequent clean cell.
The existing signing and packaging policy applies.

## Qualification inputs and notices

Run [notices.py](notices.py) with Python 3.11+, Cargo and the shipping Rust
version on PATH. It gathers original notice files for the locked target's
normal Cargo graph, plus the QuickJS guest and Rust distribution library
notices and the project license. It uses Wasmtime's pinned upstream root notice when one of the six
mapped family crates lacks its own copy. The generator checks the binary's
format and architecture against the requested target and ties the notice files
to the library, Cargo lock and guest digests.
The candidate's AOT compiler and fixture parser are build inputs outside this
runtime inventory. The bundled Rust attribution comes from the Rust sysroot.
Platform SDK and OS libraries referenced dynamically stay outside the bundle.

```sh
python3 rustlibs/codemode/bench/notices.py aarch64-apple-darwin \
  /path/to/libap_codemode.dylib /scratch/codemode-mac-arm64-notices
```

The Mac input directory for each architecture contains the native dylib, a
Rust native fixture executable as `native.test`, and a Go MCP test executable
built with `-tags codemode_aot` as `mcp.test`. Build the Rust fixture with
`cargo test --locked --release --no-run --lib` against the qualification
manifest for the same target as the dylib. Build the Go test with CGO disabled.
These fixtures use synthetic tools.

Copy the inputs to scratch on a same-architecture Mac. Use the existing
[signed library policy](../../../scripts/sign-macos-library.sh) for the dylib.
Sign the two test executables with the same Developer ID Application team and
Hardened Runtime, using the existing release host signing flags and no
entitlements. Run [hardened-macos.sh](hardened-macos.sh) with
`MACOS_NOTARY_TEAM_ID` and the three signed file paths. The script verifies the
architecture, signatures, runtime flags, and empty entitlements. Run the clock,
memory, and broker tests on those signed inputs and regenerate the notices.

The local input archive contains cross-built binaries for both Mac
architectures. The Rust fixture link issued an SDK discovery warning on the
Linux cross-build machine. The earlier Apple Silicon smoke passed with the
cross-linker's signature. The rebuilt dylibs prepared for Developer ID smoke
have SHA-256 `690920599bde502ca92e47e18c96848fdd2f9d79dd9b0e7cbe5b4c848c3f5252`
(ARM64) and `4f1fcb8c496b9752c33589147d1efce72cc8bdb56ec863107b90a79c46fb6ba8`
(AMD64). Developer ID hardened execution and Intel execution remain live
checks. The release package requires its own signed verification.

## Windows MSVC runtime qualification

On December 14, 2026, the Windows x64 research build used Rust 1.99.1 and the
installed MSVC 14.44.35207 toolset. The lockfile and vendored registry sources
were staged in scratch and Cargo ran offline with two jobs. The build first
exhausted the default Windows build-script stack while Cranelift compiled
QuickJS. The explicit 8 MiB build-time stack resolved that. The runtime cap is
still 1,024 Wasm pages. The Linux AMD64 library rebuilt byte-for-byte after
that change.

For the current split build, use the hosted Windows entry point below. The earlier combined-build DLL passed callback reentry,
two-cell and actor scope, timers, cancellation of both running JavaScript and
pending synthetic tools, direct 64 MiB cap enforcement and OOM behavior.
The PE imports include system DLLs, Universal CRT APIs and `VCRUNTIME140.dll`.
The qualification input bundle includes the library, two test executables and
notices. The system and Visual C++ libraries resolve from the Windows installation.

## Hosted Hardened Runtime qualification

The local macOS wrapper checks the Apple Silicon binary.

The original hosted script built the dylib and existing fixtures
natively with the pinned toolchains and records the unsigned hashes. It signs
those three files in place with Hardened Runtime and records their new hashes.
The qualification step verifies the signatures and architecture and checks the
signed hashes before the runs, after the runs, and after generating notices.
The evidence archive holds the exact dylib and executables, both checksum
lists, the checkout commit, Rust toolchain, fixture log, and the notice manifest
bound to the signed dylib. The MCP fixture loads that dylib by absolute path.
Signing credentials are confined to the signing step. The hosted wrapper now
uses the split runtime build and versioned assembly described below.

Local validation linted the full workflow with actionlint 1.7.12. A Linux
orchestration fixture simulated the build and signing tools for both runners,
using both previously built Mach-O libraries and the real notice generator. It
verified archive hashes, target checks, and rejection of mutations before
signing, before testing, and inside a fixture run. Developer ID signing and
Hardened Runtime execution of these exact bytes remain hosted checks.

## Runtime-only library measurement

The production manifest gate checks direct normal, development, build, and
explicit target dependency tables for `pm`, `db`, `secrets`, `codemode`,
`ap_abi`, `ap_mem`, and each top-level `harness_*` library. It permits
local `ap_abi` and `ap_mem` and `cc`, with the exact existing
`chacha20poly1305` exception scoped to the Secrets normal dependency table.
The production Code Mode manifest and gate are unchanged.

The narrow exception for a separately pinned Code Mode runtime would cover
only its normal dependency table and the following exact direct specifications,
with the existing local `ap_abi` path.

```toml
wasmtime = { version = "=48.0.11", default-features = false, features = ["std", "runtime"] }
wasmtime-wasi = { version = "=48.0.11", default-features = false, features = ["p1"] }
wiggle = { version = "=48.0.11", default-features = false }
tokio = { version = "=1.54.2", default-features = false, features = ["sync"] }
```

Pin the resolved lock and feature graph as part of the approval. WASI P1
brings P2 internals, and small Cranelift data-structure crates remain in the
runtime graph. The AOT compiler and WAT parser stay on the separate build
side. Bind the input Wasm, Wasmtime patch version, target, engine configuration,
and prepared code digests to the library's provenance. Embed the verified
output at compile time. Wasmtime's trusted deserialization step is the same
one exercised in the existing qualification library.

On December 14, 2026, paired Linux AMD64 release builds used Intel i9-12900K,
Go 1.27.3, Rust 1.99.1, two jobs, CPU affinity 4,6, offline registry sources,
and separate empty Cargo target directories. Other host workloads were active,
so the cold figures are a local sizing observation. A scratch copy removed the
qualification manifest's build dependencies and `build.rs` and embedded the
same precompiled guest and clock fixture bytes. The release profiles otherwise
matched. Cold is one clean pair. Cached and source-only results are medians
of three and three-to-four runs respectively.

| Observation | Existing AOT build + runtime | Runtime-only build |
|---|---:|---:|
| Cold release wall time | 113.77 s | 94.27 s |
| Cold peak process RSS | 1,932,940 KiB | 1,063,396 KiB |
| Cached build median | 0.09 s | 0.07 s |
| Source-only rebuild median | 6.54 s | 6.59 s |
| Resolved non-dev build packages, including both local crates | 172 | 146 |
| Resolved third-party runtime packages on Linux AMD64 | 103 | 103 |
| Cargo target directory after release build | 1.6 GiB | 1.1 GiB |
| Release library bytes (Linux `.so`) | 37,277,456 | 37,275,408 |

The four direct runtime specs above preserve the third-party runtime package
inventory on all five targets. It contains 103 packages on Linux AMD64 and
Intel macOS, 101 on Linux ARM64 and Apple Silicon, and 104 on Windows MSVC.
The scratch runtime build omitted the compiler and WAT parser from its build
graph. It passed the five Rust fixtures and all ten native MCP broker checks,
including the 64 MiB cap, blocked WASI wait and concurrent cell isolation. The
scratch runtime lock SHA-256 is
`4cb5637c55c35c2f34605427624faaac3141ddbd1227d04ae8ca6c4ff4bd82` and the
Linux AMD64 `.so` SHA-256 is
`fbec82f918fde935f4e71797c73cfc29e56b7f8ee24467f14ed26fdef63ca058`.
The prepared Linux AMD64 guest SHA-256 is
`e43ed1a744f8dd5cbe12e7c66a9dccade031df9168691677d4d11b4f6043cb35`.
The compile-time improvement covers cold build resources. Warm edit and binary
size results are essentially the same. Production policy stays unchanged.

## Local runtime-only candidate

The independent qualification workspace in [runtime](../runtime/Cargo.toml)
uses its Cargo package version for the local pin. The initial candidate is
`lib/codemode/v0.1.0`. The locked qualification crate builds a standalone AOT
producer. It compiles the guest and clock fixture with the shared engine
configuration. The runtime crate embeds those bytes through its build script.
See [build and allocation profiling](leaf-budget.md) for the split costs.
Its lock and native library build exclude the Wasmtime compiler and the guest
WAT frontend. The clock module is embedded only in the Rust test executable.
The WASI P1 binding generator still uses its WITX parser at build time.

Use a clean checkout, Python 3.13 or newer, the pinned Rust and Go toolchains,
Rust distribution library notices, and a native target linker. Linux uses
cargo-zigbuild 0.24.1 and Zig 0.15.2 for the same glibc 2.17 library floor as the
other native libraries. Windows requires the x64 MSVC developer environment.
Use a private Cargo cache directory for this checkout.
The build must trust its local compiler, checkout, Cargo sources, and cache.
Never pass downloaded or unverified compiled modules to the runtime build.

For a Linux AMD64 lane, run from the repository root:

```sh
mkdir -p .build
release=rustlibs/codemode/bench/release.py
rustup run 1.99.1 python3 -B "$release" prepare linux/amd64 .build/codemode-lane .build/codemode-target
rustup run 1.99.1 python3 -B "$release" qualify linux/amd64 .build/codemode-lane
python3 -B "$release" assemble .build/codemode-v0.1.0 .build/codemode-lane
python3 -B "$release" verify .build/codemode-v0.1.0
(cd .build/codemode-v0.1.0 && sha256sum -c checksums.txt)
```

The lane runs the five Rust fixtures and eleven tagged MCP tests, including the
ABI header, guest reentry, the 64 MiB Wasm cap, blocked WASI wait cancellation,
and actor and concurrent-cell isolation. The MCP test executable opens the
exact library by absolute path. Qualification verifies the fixture inputs
before and after execution. Each lane records the commit, toolchains, source
and lock hashes, prepared-code hashes, test results, and artifact-bound notices.

Assembly accepts qualified lane directories and extracted qualification
archives from the same commit, with one entry per target. Assets use the existing native release filenames and manifest shape.
The manifest lists the targets present, and `checksums.txt` covers those assets,
evidence, and notices. A one-lane bundle is valid local evidence. Use the same
source checkout to verify any copied bundle and compare its checksum identity
against the trusted builder record. The local verifier checks package integrity
and evidence consistency. macOS signature and fixture checks run on the native
lane before assembly.

### Hosted Windows MSVC qualification

The [Release workflow](../../../.github/workflows/release.yml) accepts the
`codemode-windows` mode on the `dev2-codemode-windows-dispatch` branch. The repository
owner must initiate the run and any rerun. The job checks out the dispatch SHA
and uploads an Actions artifact. It uses `windows-2025-vs2026`, Python 3.13,
and the Go version from `go.mod`. It needs no signing secrets or publish
permissions. Release dispatch on a candidate ref already worked for the DB
qualification run 49382664401. The equivalent local runner command is:

```powershell
./rustlibs/codemode/bench/hosted-windows.ps1 -Scratch (Join-Path $env:RUNNER_TEMP 'codemode-windows-msvc')
```

The script requires a fresh scratch directory with 12 GiB free and selects
the installed MSVC x64 tools and SDK via Visual Studio. It installs the pinned
Rust MSVC toolchain from `rustlibs/rust-toolchain.toml`. Both Cargo builds use
their committed lockfiles. The qualification build produces the guest and clock
AOT blobs, and the independent runtime build generates the DLL and the native
tests. The 64 MiB limit and blocked WASI wait are checked directly by the Rust
fixtures. The tagged MCP executable opens that same DLL and checks broker behavior.

Collect the `codemode-windows-msvc-<dispatch SHA>` artifact. Its manifest pins
the DLL and `checksums.txt` binds both fixture binaries, their log, the AOT input digests, and the runtime
notices. The build record includes the runner image, MSVC toolset, SDK, and
locked runtime build graph. The graph excludes the guest AOT compiler and WAT
frontend. The package verifier requires the matching source commit and checks
the dependency record, all expected fixture results, and each artifact hash.

### Signing and production gates

Wait for Release to clear the signing slot. Use the same clean, committed
checkout on both native runners with Python 3.13 or newer and the Go version
from go.mod. Each job needs a fresh output directory under RUNNER_TEMP.

The repository owner can select these two lanes in Release with

~~~sh
gh workflow run release.yml --repo olegpustovit/agentpack --ref dev2-codemode-macos-dispatch \
  -f mode=codemode-macos -f codemode_sha="$APPROVED_SHA"
~~~

Set APPROVED_SHA to the full reviewed commit on the named ref. Release requires
the dispatch SHA and workflow SHA to match that input. Both the original actor
and the triggering actor must be the repository owner. Only the signing step
receives signing secrets. The fixture step uses the Developer ID team recorded
by that step. This mode uploads only per-architecture qualification evidence.
Run the local selection checks with Python and PyYAML using
`python3 rustlibs/codemode/bench/test-macos-dispatch.py`.

| Target | Runner | Rust target |
| --- | --- | --- |
| darwin/arm64 | macos-26 | aarch64-apple-darwin |
| darwin/amd64 | macos-26-intel | x86_64-apple-darwin |

Use three steps so certificate credentials are confined to signing. Set
MACOS_SIGNING_CERTIFICATE, MACOS_SIGNING_PASSWORD, and MACOS_SIGNING_IDENTITY
in the sign step along with MACOS_NOTARY_TEAM_ID.
Use the Developer ID Application team of the release host. Run these commands
from the checkout on each runner with TRIPLE set from the table:

	script=rustlibs/codemode/bench/hosted-macos.sh
	lane="$RUNNER_TEMP/codemode-$TRIPLE"
	bash "$script" prepare "$TRIPLE" "$lane"
	bash "$script" sign "$TRIPLE" "$lane"
	bash "$script" qualify "$TRIPLE" "$lane"

Prepare records the native Rust host, the runner and SDK, the locked runtime
build graph, and hashes of the AOT producer and its two outputs. Qualify
checks the Developer ID team, secure timestamp, native architecture, runtime
flag and empty entitlements of all three files. The Rust executable tests the
64 MiB cap on a module with no declared maximum and cancellation after WASI
Preview 1 enters its clock wait. The Go executable opens the exact signed
dylib and checks the synthetic tool broker, nested cancellation and chat
ownership. Notices are generated against that same signed dylib.

Retain each qualification.tar.gz from its native runner. Extract both archives
into separate directories, pass both to release.py assemble, and run
release.py verify on the combined bundle against the same checkout. Any
re-sign requires another qualification run and regenerated notices and pins.
Verify library validation with the actual product host before selection.

At the time, production still required all native lanes for this runtime lock and
exact release bytes, a supported host loader and production ABI capability,
a separately approved dependency exception scoped to the four pinned normal
specifications above, and the production host's exact version and SHA-256
selection. Re-run the paired start and cap benchmarks and release checks on
that integrated configuration. The qualification library reports ABI 1.0 and
zero capabilities and exposes the guest ABI used by the synthetic test loader.
The production dependency gate and the wazero default stay in force.

## 64 MiB cap benchmark

Linux AMD64, i9-12900K, Go 1.27.3, wazero 1.9.0, and the split producer
library at source 3691f0d56f6d78a24d1f306491069a8a2e05d3b8. Its SHA-256 is
64f42c7f7ce068068b3e00ed4ce75558bd81f540a529154f68cc1dc9d07d6144.
Each value is the median of five alternating runs at GOMAXPROCS=2. Growth and
the two full cells ran for 30 iterations per sample. Host rejection repeated
against one cell already at the cap, for 350 ms per sample. The cap tests passed
on all three paths before timing.

| Operation | Shipping wazero | Same QuickJS-NG guest on wazero | QuickJS-NG Wasmtime AOT |
| --- | ---: | ---: | ---: |
| Grow untouched linear memory to 64 MiB, fresh instance | 4.715 ms | 3.451 ms | 5.540 µs |
| Reject one host-requested page at 64 MiB | 2.511 ns | 2.535 ns | 472.4 ns |
| Fresh cell, allocate and touch 62 MiB | 26.287 ms | 23.257 ms | 22.885 ms |
| Fresh cell, reject two live 33 MiB arrays | 9.038 ms | 9.361 ms | 11.864 ms |

Build the MCP test binary with CGO_ENABLED=0 and -tags codemode_aot and
run from internal/gateway/mcp. For each engine configuration, run these
commands on the same binary. Use AGENTPACK_CODEMODE_ENGINE=shipping for the
shipped image and quickjs-ng for the same-guest control. For the native lane,
also pass -code-test-aot-library with the absolute library path.

~~~sh
GOMAXPROCS=2 "$MCP_TEST" -test.run='^TestCodeCell(Linear|Hard)MemoryLimit$' -test.bench='^BenchmarkCodeCellCap$/^(grow|touched62MiB|guestOOM)$' -test.benchtime=30x -test.benchmem
GOMAXPROCS=2 "$MCP_TEST" -test.run='^$' -test.bench='^BenchmarkCodeCellCap$/^reject$' -test.benchtime=350ms -test.benchmem
~~~

Wasmtime's reserved mapping avoids the wazero Go backing-array allocation on
untouched growth. The Go allocation difference was 560 bytes versus 64 MiB.
The Go counters exclude native allocations and resident memory. Once the cell
touches the pages, the same-guest timing ranges overlap. The host rejection
row includes the native FFI, memory-export lookup, and error path. Its direct
host call measures a different path from guest Wasm memory.grow.

The over-cap cell is 2.83 ms slower than shipping wazero. A candidate needs
to cut about 24% of its current OOM-cell time to match that baseline.
Measure the first allocation and the subsequent guest allocation failure
independently before changing the cap path. Retain the exact page limit,
per-cell state, and independent limiter fixture when measuring any change.
Repeat on Linux ARM64 before applying the release gate.

### First allocation and second refusal checkpoint

The two phase benchmarks use a fresh runtime per iteration. The refusal
benchmark keeps the first 33 MiB array live and times only the second eval.
The initial run stopped during the fifth round. Earlier samples from that
run put shipping wazero at 4.87 ms and 182 µs (five samples), QuickJS-NG on
wazero at 5.14 ms and 174 µs (four), and QuickJS-NG on Wasmtime at 10.18 ms
and 116 µs (four) for first allocation and second refusal respectively.

Separate process profiles with 140 full over-cap cells and one prerequisite
cap test recorded 119,834 minor faults on same-guest wazero and 1,246,819 on
Wasmtime. System CPU time was 0.38 s and 2.39 s, respectively. Native user
samples also showed a libc byte-fill instruction. This points to first-touch
page cost as the main target for investigation. The profiles cover the whole
test process and cannot assign all faults to the first allocation.

The checkpoint changed the virtual reservation from 64 MiB to 4 GiB in the
shared Wasmtime configuration. The 64 MiB per-Store limiter and guest bytes
stay fixed. See the [Apple silicon follow-up](../../../docs/research/code-mode-runtime.md)
for the linked native library, independent cap and host-wait fixtures, and
the paired comparison against both wazero images.
