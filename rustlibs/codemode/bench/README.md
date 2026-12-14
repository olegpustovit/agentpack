# Phase 6 QuickJS-NG experiment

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
3.11 or later.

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
process address-space cap. This experiment measured Linux amd64. The new bridge
was unverified on Linux ARM64, and macOS and Windows would need equivalent OS
confinement and verified resource budgets. Production would also need the
full actor-bound gateway catalog and its authorization and bridge semantics.

On Linux amd64 (Core i9-12900K, GCC 13.3.0, Go 1.27.3), five samples of at
least 250 ms each gave the following time per cell. The native timings include
process launch, confinement, the parent broker and child reaping. The wazero
timings include the shipping cell lifecycle and full bridge setup. The two
harnesses differ in engine revision, host language and bridge implementation.

| Cell | Native child median (range) | Wazero gateway median (range) |
|---|---:|---:|
| Return 42 | 1.654 ms (1.557–1.681) | 7.784 ms (6.319–9.630) |
| Catalog and two parallel echoes | 1.958 ms (1.887–2.149) | 7.687 ms (6.815–10.936) |
