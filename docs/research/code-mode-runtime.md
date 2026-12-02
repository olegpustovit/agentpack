# Code mode runtime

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
