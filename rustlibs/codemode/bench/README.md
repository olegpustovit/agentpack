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
