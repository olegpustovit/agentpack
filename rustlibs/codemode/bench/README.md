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

Reuse the pinned QuickJS checkout above and run from the repository root:

```sh
ulimit -c 0
(
  cd rustlibs/codemode
  cc -O3 -D_GNU_SOURCE -I.phase6/quickjs bench/child.c \
    .phase6/quickjs/{quickjs,dtoa,libregexp,libunicode}.c -lm -pthread -o .phase6/child
  python3 - <<'PY'
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

bench = Path.cwd()
command = [bench / '.phase6/child', bench / '../../internal/gateway/mcp/code_runtime.js']
with tempfile.TemporaryDirectory(dir=bench / '.phase6') as scratch:
    def run(request, expected):
        reply = subprocess.run(command, input=request, capture_output=True,
                               cwd=scratch, env={}, timeout=2, check=True)
        assert reply.stdout == expected and not reply.stderr, reply

    run(b'limit\n', b'ENOMEM\n')
    run(b'confine\n', b'EPERM\n')
    run(b'heap\n', b'heap capped\n')
    run(b'return\n', b'42\n')
    samples = []
    for _ in range(5):
        start = time.perf_counter()
        count = 0
        while True:
            run(b'return\n', b'42\n')
            count += 1
            elapsed = time.perf_counter() - start
            if elapsed >= .25:
                break
        samples.append(elapsed * 1000 / count)
    print(samples, 'median', statistics.median(samples), 'ms/cell')
PY
)
GOMAXPROCS=2 go test ./internal/gateway/mcp \
  -run 'TestCodeCellHardMemoryLimit|TestCodeModeSandboxGlobals' \
  -bench '^BenchmarkCodeCell$/^return$' -benchtime=250ms -count=5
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
and exit. All four probes also passed on Linux ARM64. The fixture binds only
the finish callback. The native candidate
still needs tool-bridge parity, a comparable full-memory ceiling, and
confinement on macOS and Windows before production selection.
