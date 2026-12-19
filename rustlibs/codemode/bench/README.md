# Phase 6 QuickJS-NG qualification

The [native AOT qualification](aot.md) measures the same QuickJS-NG image in
`libap_codemode` under a separate 64 MiB Wasm store limit.
The Go-host comparisons below are historical. Reproduce those runs from the
recorded revision or the pre-cutover checkout `cd114a0b`. For the current Rust
release build, see the [Code Mode README](../README.md).

## Native Apple silicon comparison

Run from the checkout root with the pinned Rust and Go toolchains. Use a fresh
local AOT directory. Only load a library built from this checkout. The tagged MCP test binary stages a temporary SHA-256 pin for the regular Go loader.

~~~sh
mkdir -p .build/aot
export AP_CODEMODE_AOT_DIR="$PWD/.build/aot"
(
  cd rustlibs
  cargo build --locked --release --manifest-path codemode/qualification/Cargo.toml -j 3
  codemode/qualification/target/release/ap_codemode_precompile aarch64-apple-darwin "$AP_CODEMODE_AOT_DIR"
  cargo build --locked --release --manifest-path codemode/runtime/Cargo.toml --lib -j 2
  cargo test --locked --release --manifest-path codemode/runtime/Cargo.toml --lib --no-run -j 2
)
CGO_ENABLED=0 go test -p 2 -c -tags codemode_aot -o .build/mcp.test ./internal/gateway/mcp
lib="$PWD/rustlibs/codemode/runtime/target/release/libap_codemode.dylib"
GOMAXPROCS=2 AGENTPACK_CODEMODE_ENGINE=quickjs-ng .build/mcp.test -test.timeout=60s -test.v \
  -code-test-aot-library="$lib" -test.run='^Test(AOTLibraryABI|AOTGuestReentrantExport|CodeCellLinearMemoryLimit|CodeCellHardMemoryLimit|CodeModeSandboxGlobals|CodeToolDispatchRequiresEnabledChat|CodeCellTimersAndExit|CodeCellTerminationCancelsNestedTool|TerminateStopsCell|ConcurrentCodeCellsKeepGuestAndToolsSeparate|WaitCellRejectsOtherChats)$'
python3 -B rustlibs/codemode/bench/cell-cap.py .build/mcp.test "$lib"
~~~

Run the Rust test executable printed by Cargo once with `--show-output` and
again with `--ignored --exact tests::allocations::warm_allocations --test-threads=1 --show-output`
for isolated process-wide allocation counts. The [Mac results](../../../docs/research/code-mode-runtime.md)
include measurement boundaries and the signing requirements for release.

## Selectable gateway engine

The gateway selects the verified native guest when installed. Set
`AGENTPACK_CODEMODE=off` for wazero. For the comparison arms on wazero,
`AGENTPACK_CODEMODE_ENGINE=quickjs-ng` selects the NG image and
`AGENTPACK_CODEMODE_ENGINE=shipping` selects the original image in those revisions.
The [QuickJS-NG guest build](../guest/README.md) remains reproducible from this checkout.

Both engines reuse their immutable compiled modules and retain Wasm export
handles within the cell that owns them. Each cell starts a fresh Wasm instance,
QuickJS runtime and actor-scoped tool registry. Both enforce the 64 MiB Wasm
linear-memory cap and the same cancellation, authorization and tool budgets.

To reproduce the paired run, build one MCP test binary from
`d512ec1502aef3e0a9488342935aa7bac62982c9` and one from the selectable revision.
Run `reuse.sh` on the target from `internal/gateway/mcp` or a scratch directory
with its `testdata`. The same selectable binary runs with each engine.

```sh
CGO_ENABLED=0 go test -c -o /absolute/path/to/mcp.test ./internal/gateway/mcp
cd /absolute/path/to/mcp-test-fixtures
bash /absolute/path/to/reuse.sh /absolute/path/to/shipped.test /absolute/path/to/selectable.test
```

The runner executes the MCP suite for all three variants, then measures five
samples per condition with alternating variant order. The empty-cache and
prepared-disk measurements start a fresh test process and time its first cell.
Warm runs prime the in-process compilation cache and create a fresh cell per
iteration. Tools are in-memory fixtures. Times below are medians in ms with
minimum and maximum in parentheses.

### Linux ARM64 paired results

December 14, 2026 on Neoverse N1, Linux 6.8.0-1067-oracle, Go 1.27.3,
CGO disabled, GOMAXPROCS=2. All three MCP suites passed.

| Cell | Shipped | Shipping with reuse | QuickJS-NG `-Os` with reuse |
|---|---:|---:|---:|
| First return, empty cache | 874.489 (869.468–877.747) | 873.769 (867.063–894.785) | 530.278 (518.947–591.222) |
| First return, prepared disk cache | 114.111 (112.044–119.352) | 110.033 (108.455–113.772) | 72.785 (71.883–85.100) |
| Warm return | 10.874 (10.764–11.116) | 8.579 (8.386–8.835) | 8.656 (8.601–9.553) |
| Warm catalog and two echoes | 11.918 (11.850–11.960) | 9.388 (9.194–11.781) | 9.912 (9.476–10.692) |

Against shipping with reuse, QuickJS-NG cut the empty-cache and prepared-disk
medians by 39% and 34%. Its warm return and parallel medians were 0.9% and 5.6%
higher. The default engine with reuse improved both warm medians over shipped.

Native macOS ARM64 and Windows AMD64 passed seven targeted checks per engine,
covering engine selection, both memory ceilings, sandbox globals, actor and
guest isolation, and running-code and nested-tool cancellation. The macOS
AMD64 MCP test binary cross-compiled. Execution on that target and qualification
of packaged release artifacts remain open.

## Historical experiments

The following procedures and measurements refer to pre-integration revisions.
Use revision `d512ec15` for the historical `reuse.patch` and script arguments.

The repository and cached Go module contain the production Wasm image. The
module declares QuickJS-NG as a source submodule, which is absent from the Go
module cache. The experiment builds the same upstream engine family from
pinned source without adding a Cargo dependency or vendoring source.

From the repository root on Linux with Bash and a C compiler, run:

```sh
mkdir -p rustlibs/codemode/.phase6
git clone https://github.com/quickjs-ng/quickjs.git rustlibs/codemode/.phase6/quickjs
git -C rustlibs/codemode/.phase6/quickjs checkout --detach d7215b0ad3fc2c562e8317fd9bca058fd4863804
(
  cd rustlibs/codemode
  cc -O3 -D_GNU_SOURCE -I.phase6/quickjs bench/native.c \
    .phase6/quickjs/{quickjs,dtoa,libregexp,libunicode}.c -lm -pthread -o .phase6/native
  .phase6/native
)
GOMAXPROCS=2 go test ./internal/gateway/mcp \
  -run 'TestCodeCellHardMemoryLimit|TestCodeModeSandboxGlobals' \
  -bench '^BenchmarkCode(VM|Cell)$' -benchtime=250ms -count=5
```

`BenchmarkCodeVM` and the native executable each create a fresh runtime and
context, evaluate `42`, and close the runtime. The Go benchmark primes wazero's
compilation cache before timing. `BenchmarkCodeCell` separately measures the
production gateway path, including the prelude and tool bridge. The native
benchmark uses QuickJS-NG v0.18.0 and the Go benchmark uses the engine embedded
in FourCoreLabs/qjs v0.1.2, so the results compare the shipping Wasm stack and
a candidate native stack, with different QuickJS revisions and bindings.

## Results

Linux amd64, Intel Core i9-12900K, GCC 13.3.0, Go 1.27.3. Medians of
five warm samples of at least 250 ms each.

| Workload | Median per cell |
|---|---:|
| Native VM, evaluate 42 | 68.6 µs |
| wazero VM, evaluate 42 | 2.163 ms |
| wazero gateway cell, return 42 | 5.560 ms |
| wazero gateway cell, two parallel echo tools | 6.371 ms |

Both engines accept a 60 MiB typed array and reject two live 33 MiB arrays
with a memory error. The native build omits quickjs-libc and registers no
module loader. Its probe verifies that the standard library globals are
absent and importing qjs:std is rejected. The gateway sandbox test also
checks the production bridge.

The native experiment wins engine startup by about 32×. QuickJS's heap limit
applies to engine-accounted allocations. The production Wasm runtime adds a
64 MiB ceiling on the entire guest linear memory and confines engine memory
accesses to that guest memory. An in-process native library would execute C
with access to the gateway address space. The native result therefore falls
short of the cap and isolation gate. The experiment is standalone and the
gateway continues to use wazero. Native tool-bridge performance and
platforms other than Linux amd64 were outside this measurement.

## Linux child process follow-up

This fixed return-42 fixture loads the gateway's actual prelude, starts its
async entry point, drains the promise queue, and returns the result through a
pipe. Every iteration includes process creation, applying limits, request and
reply I/O, and waiting for process exit. Only the finish callback is bound.
The shipping wazero benchmark runs the same return cell with the full bridge.

Linux amd64, Core i9-12900K, GCC 13.3.0. Five samples of at least 250 ms each.

| Return-42 cell | Median | Sample range |
|---|---:|---:|
| QuickJS-NG child | 1.271 ms | 1.207–1.283 ms |
| Shipping wazero gateway cell | 5.782 ms | 5.548–11.025 ms |

The child applies a hard and soft 96 MiB Linux address-space cap before
reading the request. The 64 MiB QuickJS heap limit sits within that cap. A
separate request tests the OS cap by asking the C allocator for 128 MiB and
requiring ENOMEM. The address-space cap includes executable mappings, native
stack and allocations made outside QuickJS. The wazero limit covers 64 MiB
of guest linear memory. These are different ceilings. The parent gives each
child a two-second benchmark deadline and waits for it to exit.

Process separation protected the gateway's address space in the original
child experiment. Clearing the environment and using a scratch working
directory alone left filesystem and network permissions intact. Omitting QuickJS native modules limits the JS API surface. It leaves
OS resources accessible to native code in the child. Matching wazero would
require OS confinement on every supported platform and a broker that retains
the existing actor, authorization, cancellation, and bridge-budget rules.
Only the Linux memory probe and the fixed no-tool cell were exercised.
Production continues to use wazero.

The current driver also runs the tool-bridge fixtures described below. Reuse
an existing checkout at the pinned QuickJS revision via the include and source
paths, or use the checkout above. Run from the repository root with Python
3.10 or later.

```sh
ulimit -c 0
(
  cd rustlibs/codemode
  cc -O3 -D_GNU_SOURCE -I.phase6/quickjs bench/child.c \
    .phase6/quickjs/{quickjs,dtoa,libregexp,libunicode}.c -lm -pthread -o .phase6/child
)
python3 rustlibs/codemode/bench/bridge.py rustlibs/codemode/.phase6/child
GOMAXPROCS=2 go test ./internal/gateway/mcp \
  -run 'TestCodeCellHardMemoryLimit|TestCodeModeSandboxGlobals' \
  -bench '^BenchmarkCodeCell$' -benchtime=250ms -count=5
```

## Linux syscall confinement follow-up

The child now reads the trusted prelude, initializes an empty runtime, and
installs an architecture-checked seccomp allowlist before reading any request. The
benchmark parent passes only the standard streams. The kernel permits stream
I/O, allocation, time, randomness and process exit. The probe verifies that
opening even the prelude and creating an ordinary network socket both return
`EPERM`. The native heap probe accepts a 60 MiB typed array and reports an
out-of-memory exception for two live 33 MiB arrays. The separate 128 MiB C
allocation still fails under the 96 MiB address-space cap.

Five alternating Linux amd64 samples measured 1.291 ms per cell before
confinement and 1.364 ms with the filter. A separate five-sample wazero return
cell run measured 5.847 ms. The child timings include clean process startup
and exit. All four original probes also passed on Linux ARM64. At that stage
the fixture bound only the finish callback.

## Linux tool-bridge follow-up

The child runs the real gateway prelude and discovers a one-entry JSON catalog
from the parent through the prelude's lazy discovery callback. The parallel
fixture calls the parent's in-memory integer echo twice through Promise.all.
The parent sends the second completion first and the child uses the prelude's
resume entry point to settle both promises. The wazero comparison runs both
calls and catalog enumeration through the shipping gateway bridge.

The parent starts a fresh confined process with an empty environment, scratch
working directory, and pipes for input and output. It caps total protocol bytes
at 4 KiB in each direction and checks call IDs, catalog membership and input
type. It rejects an oversized finish frame. The cancellation probes hold both
callbacks open, then cancel from the caller or expire the parent's deadline.
Both paths cancel the callbacks, kill the child and reap it. The fixture
protocol accepts only predefined workloads and the in-memory echo tool.

The native bridge is benchmark-only. The Wasm production path keeps its 64 MiB
linear-memory ceiling. The child retains a 64 MiB QuickJS heap cap and 96 MiB
process address-space cap. The platform qualification and remaining production
gaps are listed below.

On Linux amd64 (Core i9-12900K, GCC 13.3.0, Go 1.27.3), five samples of at
least 250 ms each gave the following time per cell. The native timings include
process launch, confinement, the parent broker and child reaping. The wazero
timings include the shipping cell lifecycle and full bridge setup. The two
harnesses differ in engine revision, host language and bridge implementation.

| Cell | Native child median (range) | Wazero gateway median (range) |
|---|---:|---:|
| Return 42 | 1.654 ms (1.557–1.681) | 7.784 ms (6.319–9.630) |
| Catalog and two parallel echoes | 1.958 ms (1.887–2.149) | 7.687 ms (6.815–10.936) |

## Linux ARM64 qualification

On Linux aarch64 (Neoverse N1, kernel 6.8.0-1067-oracle, GCC 11.4.0,
Python 3.10.12, Go 1.27.3), the tool-bridge driver passed the syscall and
memory probes, catalog discovery, reverse-order replies, caller cancellation,
deadline and oversized finish checks. The matching wazero gateway test binary
passed its memory and sandbox tests. Both ran in scratch with synthetic tools
only. The Go test binary was cross-compiled with CGO disabled and run directly
on ARM64.

| Cell | Native child median (range) | Wazero gateway median (range) |
|---|---:|---:|
| Return 42 | 2.392 ms (2.379–2.501) | 10.908 ms (10.791–11.303) |
| Catalog and two parallel echoes | 2.828 ms (2.761–2.856) | 12.001 ms (11.793–12.365) |

Five samples per workload, at least 250 ms each. The native parallel fixture
was about 4.2× faster on this host.

## Phase 6 gate audit

| Boundary | Confined benchmark child | Production wazero cell |
|---|---|---|
| Address space | Dedicated native process. The C engine can access its own address space. The gateway is in the parent. | Guest memory accesses stay inside Wasm linear memory in the gateway process. Explicit host imports cross that boundary. |
| Ambient access | Empty environment and scratch directory. The trusted prelude and runtime initialize before the architecture-checked seccomp filter. Afterward the kernel permits stream reads and writes, allocation syscalls, time, randomness, signal return and exit. Existing descriptors are the parent pipes and the discarded stderr stream. The probes check denial of file opens and socket creation. | No WASI filesystem mount or QuickJS native host modules. The module receives configured WASI imports and the explicit tool callback proxy. It has no native syscall interface. |
| Memory | QuickJS accounts against a 64 MiB heap budget. A separate 96 MiB RLIMIT_AS covers all process virtual mappings, including executable, libraries, stack and native allocations. Neither number is an RSS limit. The 128 MiB allocation probe checks the OS ceiling, while typed arrays check the engine limit. | The QuickJS allocation limit and wazero's separate 1,024-page guest linear-memory ceiling are both 64 MiB. The latter covers the entire guest linear memory. Go runtime, tool handlers and compiler cache are outside it. |
| Time and cancellation | A two-second parent deadline starts after process creation. The deadline and caller cancellation cancel the fixture callbacks and kill and reap the child. There is no independent CPU-time limit. The test stalls both echo callbacks. | The cell has a 30-minute context independent of the initiating request. Cell cancellation interrupts Wasm and propagates to pending tool calls. Yield and wait preserve a running cell across requests. |
| Tool access and queues | Fixed scripts, one in-memory integer echo, two call IDs and 4 KiB total framing per direction. The test rejects an oversized finish frame. | Actor-scoped catalog and per-call chat tools check, real tool handlers, up to 1,024 pending calls and separate 8 MiB pending-input and pending-reply budgets. Source, output, images, timers and stored state have their own limits. |
| Platform | Linux seccomp and RLIMIT_AS. macOS and Windows would need equivalent verified confinement and limits. | The same guest boundary and cap ship across supported platforms. |

**Gate outcome:** The speed result and Linux process separation qualify this
as a benchmark. The 96 MiB address-space cap and engine heap budget do not
establish parity with the full 64 MiB guest memory ceiling. Platform coverage
and actor-bound tool semantics are also incomplete. Production selection stays
on wazero.

## Run-to-completion memory parity probe

After building the Linux child above, run the focused comparison:

```sh
python3 rustlibs/codemode/bench/bridge.py rustlibs/codemode/.phase6/child --memory-parity
GOMAXPROCS=2 go test ./internal/gateway/mcp -run '^TestCodeCellHardMemoryLimit$' -count=1
```

The probe uses a fresh confined child for each cell. It verifies the existing
native allocation and syscall checks and the parallel echo cell at both address
space caps. It then runs the same 62 MiB typed-array fixture as the wazero test,
writing one byte per 4 KiB so the allocation is used. The existing wazero test
also rejects two live 33 MiB arrays and checks recovery on a fresh cell. The
child's QuickJS heap budget stays at 64 MiB in both runs.

| Touched 62 MiB typed array | Linux amd64 | Linux ARM64 |
|---|---|---|
| Wazero, 64 MiB guest linear-memory cap | Passed | Passed |
| Native child, 96 MiB process address-space cap | Passed | Passed |
| Native child, 64 MiB process address-space cap | SIGSEGV (11) before result | SIGTRAP (5) before result |

Both native caps passed the small parallel echo workload and the syscall and
128 MiB rejection probes on both hosts. The original 96 MiB native bridge
suite and the wazero sandbox tests passed as well. The signals in the table
are observed child exit statuses. They do not identify the engine's failure
site.

**No-go for the tighter process cap.** Applying 64 MiB to the whole process
breaks a benign workload accepted by the 64 MiB Wasm guest. Keeping the 96 MiB
process cap accommodates the workload but still measures the entire address
space. A process cap includes the native executable, loader, libraries and
stack. The Wasm cap accounts for guest linear memory only. Production remains
on wazero, and the benchmark keeps 96 MiB as its default process cap.

Linux cgroup v2 memory.max accounts for charged memory, including page cache and
kernel memory, and can invoke OOM killing. It uses a different memory metric
from a guest linear-memory cap. On macOS, XNU applies RLIMIT_AS to the Mach VM
map and rejects limits below current map usage. Windows Job Object process
memory limits account for committed virtual memory. None of these OS limits
exposes a separate guest arena. Hooking QuickJS's allocator or reserving a fixed
arena could bound engine allocations but would still leave native stack and
other runtime allocations outside that arena. That would be a different gate.
The Linux seccomp policy also requires a platform-specific counterpart on macOS
and Windows. Neither platform was exercised by this probe.

- [Linux cgroup v2 memory controller](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html#memory)
- [Apple XNU resource limits](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/kern_resource.c)
- [Windows Job Object resource limits](https://learn.microsoft.com/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information)

## QuickJS-NG Wasm qualification

The paired build reuses the C bridge and CMake target in FourCoreLabs/qjs
v0.1.2. It builds QuickJS-NG v0.18.0 at
`d7215b0ad3fc2c562e8317fd9bca058fd4863804`, adapts two C API calls in the
scratch copy, and links a 1,024-page maximum into the candidate image.
Wazero v1.9.0 enforces the same maximum on both images. Both test binaries
use the shipping Go runner, actor-scoped tool dispatch, prelude, promise pump,
and cancellation. The only runtime input changed is the embedded Wasm image.
The alternate module file and all binaries live under `.build/`.

From the repository root on Linux, use the existing QuickJS-NG checkout
from the first experiment, WASI SDK 27.0 (Clang 20.1.8), CMake 3.28.3, and
Binaryen 108 (`wasm-opt` on `PATH`).

```sh
bash rustlibs/codemode/bench/wasm.sh /path/to/quickjs /path/to/wasi-sdk-27.0
```

The script runs the MCP package tests against both binaries. The direct
linear-memory test grows the current instance to exactly 64 MiB and verifies
that the next page is rejected. The separate JavaScript test accepts and
touches 62 MiB, rejects two live 33 MiB arrays, and checks recovery on a fresh
cell. The suite also checks the sandbox globals and module rejection, nested
tool overlap, actor scoping, chat tool authorization, timers, and both
running-code and pending-tool cancellation. The benchmark uses a return-42
cell and a cell that enumerates the catalog and awaits two synthetic echoes.

Cold runs time one return-42 cell per fresh process and include Wasm
compilation with an empty cache. Warm runs compile the module before timing
and create a fresh cell per iteration. The script alternates pair order over
five samples and times each warm workload for at least 750 ms per sample.

### Paired results on Linux amd64

December 14, 2026 on WSL2, Intel Core i9-12900K, Go 1.27.3, CGO disabled,
GOMAXPROCS=2, with CPU affinity 4,6. The test binaries start the timed path at
`codeCell.run`. A second five-pair pass reused those exact binaries after
concurrent build activity subsided. Times below are medians in milliseconds
with the minimum and maximum in parentheses.

| Cell | First pass shipping | First pass candidate | Repeat shipping | Repeat candidate |
|---|---:|---:|---:|---:|
| Cold return 42 | 476.710 (439.045–723.749) | 489.351 (469.765–602.943) | 471.157 (439.930–547.911) | 515.537 (446.938–639.670) |
| Warm return 42 | 9.135 (5.465–10.943) | 5.930 (5.660–12.336) | 5.727 (5.331–7.406) | 6.704 (5.702–8.307) |
| Warm catalog and two echoes | 7.608 (6.107–8.857) | 6.380 (6.111–13.741) | 6.271 (6.018–10.049) | 8.125 (5.996–10.389) |

Both MCP suites passed. Disassembly confirmed the candidate memory declares a
three-page minimum and a 1,024-page maximum. The shipping image declares the
same minimum and relies on wazero for its maximum. The only additional
import is `wasi_snapshot_preview1.random_get`, supplied by wazero’s default
deterministic random source. Module configuration and the tool bridge stay
the same.

Two fresh build directories produced the same candidate image SHA-256. The
baseline is the unmodified Go module-cache image from qjs commit
`8499b0178dedf8eed9fa9b1df9230776f910d979`.

| Image | Bytes | SHA-256 |
|---|---:|---|
| FourCoreLabs/qjs v0.1.2 shipping | 1,038,150 | `faa5f7d4f565e816fa6056484aa80c07c133e7a3cceb4ecce777d7b12842db3f` |
| QuickJS-NG v0.18.0 candidate | 1,401,660 | `9d185acd9b31f397805338926ac97d06c5d943df3b2a9af017a647448667d3f7` |

**Gate outcome:** The candidate preserves the 64 MiB Wasm guest boundary.
It had a slower median cold start in both passes. Its warm speed advantage
in the first pass did not reproduce. Production stays on the shipping image.
A repeatable startup win, qualification on the remaining supported targets,
and a pinned product release with no mismatch are still required before
retiring the shipping path.

## Compiled-module and cell setup follow-up

CPU and allocation profiles measured the exact `codeCell.run` path for the
same two synthetic workloads. The first cold return cell spent about 390 ms
of 400 ms sampled in wazero compilation for the shipping image and 410 ms
of 410 ms for QuickJS-NG (10 ms sampling resolution). The profiles began
before benchmark setup, so those figures use only the cell runner subtree.
The qjs binding already retains the compiled guest module and its wazero
configuration across cells in a process. A per-cell rebuild of that module
is absent from the warm path.

The initial warm QuickJS-NG profile attributed 15.9% of CPU samples to hashing
its 1.4 MB image on every cache lookup and 46.6% of allocated bytes to creating
exported Wasm call handles. The shipping image spent 11.6% on the image hash
and 48.4% of allocated bytes on call handles. Guest execution itself appears
mostly as external code in these profiles.

`reuse.patch` makes two changes in scratch copies of the pinned qjs module.
It computes the embedded image's hash once while continuing to hash
caller-supplied image bytes. It retains each export handle only inside its
own cell instance. Reentrant calls get a separate handle while the original
is active. The gateway still instantiates a fresh Wasm guest, filesystem
configuration, QuickJS context, and tool proxy registry on every cell. Each
instance keeps the 1,024-page hard limit and the existing context cancellation
options. The patch also tests same-export reentry through a benign callback.

From the repository root, pass the locally built candidate image from the
previous qualification to the follow-up runner.

```sh
bash rustlibs/codemode/bench/reuse.sh /path/to/qualification/qjs/qjs.wasm
```

The runner tests four variants. Shipping and QuickJS-NG each run with and
without the same binding changes. The first-cell tests use a fresh process
with either an empty cache or a private disk cache previously seeded by one
return-42 cell of the same variant. Warm tests prime that process's module
cache before timing. Each condition takes five samples with alternating
variant order. The disk-cache flag belongs to the test binary.

To capture profiles from an output directory printed by the runner, set
`binary` to that directory's absolute `shipping`, `candidate`, or
`candidate-reuse` path and run these commands from `internal/gateway/mcp`.

```sh
profiles=$(mktemp -d)
GOMAXPROCS=2 "$binary" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.cpuprofile="$profiles"/codemode-cold.cpu
GOMAXPROCS=2 "$binary" -test.run='^TestCodeCellLinearMemoryLimit$' -test.bench='^BenchmarkCodeCell$' -test.benchtime=3s -test.cpuprofile="$profiles"/codemode-warm.cpu -test.memprofile="$profiles"/codemode-warm.mem
```

### Reuse measurements

December 14, 2026 on Linux amd64 (WSL2, Core i9-12900K, Go 1.27.3,
CGO disabled, GOMAXPROCS=2, CPU affinity 4,6). Five-sample medians in ms.

| Cell | Shipping | QuickJS-NG | Shipping with reuse | QuickJS-NG with reuse |
|---|---:|---:|---:|---:|
| First return, empty cache | 458.130 | 447.196 | 407.766 | 421.387 |
| First return, prepared disk cache | 53.686 | 51.221 | 51.180 | 52.638 |
| Warm return | 5.561 | 5.478 | 4.240 | 3.859 |
| Warm catalog and two echoes | 7.554 | 6.002 | 4.660 | 4.214 |

QuickJS-NG with reuse had about 9% lower warm latency than the shipping image
with the same changes, but a 3% slower median on an empty cache. It allocated
1,744,885 bytes per warm return and 1,780,201 per parallel cell, down from
3,111,552 and 3,913,062 for the same image without reuse. All four MCP
suites and both reentry tests passed. The concurrent-cell test held two
synthetic tool calls open at once, checked both actor identities and results,
and verified a fresh cell had no marker from either guest.

The disk cache lowers first-cell latency on both engines. Its seeding cost
is outside those timings. Wazero keys the executable cache by module and CPU
features under a version, OS, and architecture directory. A product path
that seeds it must generate it in a trusted process for that machine or
verify a pinned machine-compatible asset before use. The built-in cache
checksum detects corruption and does not establish provenance.

### Size-optimized Wasm candidates

The cold profile pointed to the compiler, so the same CMake and wasm-opt
pipeline was run with `-Os` and `-Oz`. Pass the flag as the optional third
argument to `wasm.sh`, then run `reuse.sh` with the resulting image. Both
images declare a maximum of 1,024 Wasm pages and have the same import set as
each other. Both MCP suites passed with reuse enabled. The bench patch and
image selection remain in scratch modules.

Five-sample medians in ms on the same host, with the two size candidates and
the two shipping controls alternated in one run.

| Cell | Shipping | Shipping with reuse | QuickJS-NG `-Os` with reuse | QuickJS-NG `-Oz` with reuse |
|---|---:|---:|---:|---:|
| First return, empty cache | 412.047 | 433.876 | 280.510 | 242.704 |
| First return, prepared disk cache | 51.048 | 56.617 | 34.902 | 30.787 |
| Warm return | 5.590 | 4.433 | 4.563 | 4.907 |
| Warm catalog and two echoes | 6.266 | 4.779 | 4.950 | 5.330 |

`-Os` with reuse is the balanced candidate. It cut the empty-cache median
by 32% and the warm medians by 18–21% against current shipping. It was 3–4%
slower warm than shipping with the same binding changes. The `-Oz` build
started faster but traded away more warm time. A separate five-pair `-Oz`
run also showed a cold reduction (222.856 ms versus 404.658 ms for current
shipping). The `-Os` empty-cache range was 252.597–496.716 ms, including one
slow sample. The `-Oz` range was 214.792–258.062 ms in the four-variant run.

| Measured QuickJS-NG image | Bytes | SHA-256 |
|---|---:|---|
| `-Os` | 1,021,250 | `d3add4be835086ee5a5164467bab23ae5daa70a71cca794622c9eb9e8772b98f` |
| `-Oz` | 926,678 | `439d320a4482720dde58be340cab089f03086a9e771a66e2bede7e2a8b918591` |

The `-Os` cold profile attributed 250 ms in the cell subtree to module
compilation, compared with 390 ms for the original shipping image. In the
warm `-Os` profile the embedded image hash dropped out of the CPU profile,
call-handle creation fell to 14.8% of allocated bytes, and guest linear
memory growth accounted for 42.5%. The next warm target is memory growth and
initialization within a fresh guest, measuring both used pages and bytes
allocated to avoid exchanging lower churn for a higher per-cell footprint.

The candidate is local qualification evidence. Production uses the pinned
shipping binding and image. Integration still needs the binding change in a
pinned source revision, target qualification, and a verified product
artifact. Two fresh `wasm.sh -Os` builds produced the same 1,020,797-byte
image with SHA-256
`e2dd9b41060f47705e4a65dfb3600135f67ea30d54d5b0e7a6fd29426fc704ae`.
The earlier ad hoc build used a different relative layout and yielded the
`d3add4…` image above. Use the script's layout for reproduction and pin the
exact selected image. Cross-host byte reproduction remains unverified.

The script-built image is the selected qualification candidate. A repeat with
that exact image and reuse enabled produced these five-pair medians in ms.

| Cell | Shipping | Shipping with reuse | Script-built QuickJS-NG `-Os` with reuse |
|---|---:|---:|---:|
| First return, empty cache | 432.730 | 416.540 | 251.086 |
| First return, prepared disk cache | 50.190 | 50.559 | 33.566 |
| Warm return | 5.258 | 4.054 | 4.383 |
| Warm catalog and two echoes | 5.792 | 4.464 | 4.671 |

The selected candidate passed the MCP suite, direct reentry test, and focused
race checks for the memory cap, concurrent cell isolation, and cancellation.
Its empty-cache samples ranged from 243.836 to 276.241 ms, versus 406.513 to
578.199 ms for shipping and 392.366 to 447.964 ms for shipping with reuse.
