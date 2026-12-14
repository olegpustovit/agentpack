# QuickJS Wasm binding

The Go binding, C bridge, and original `qjs.wasm` come from FourCoreLabs/qjs
v0.1.2, commit `8499b0178dedf8eed9fa9b1df9230776f910d979`. The Go module's
checksum was `h1:deMMP5bhO+VdoKEIbLcb7rjAxY6q4e5dsKxBQ1UCIr8=`.
The local changes select the embedded image, cache compiled modules separately
by image, and let the gateway reuse export handles within a cell. The sources
and both images are part of the Agentpack module, so standard Go builds need
no C toolchain or module override.

| Image | Bytes | SHA-256 |
|---|---:|---|
| Shipping `qjs.wasm` | 1,038,150 | `faa5f7d4f565e816fa6056484aa80c07c133e7a3cceb4ecce777d7b12842db3f` |
| QuickJS-NG `qjs-ng.wasm` | 1,020,797 | `e2dd9b41060f47705e4a65dfb3600135f67ea30d54d5b0e7a6fd29426fc704ae` |

Reproduce the candidate from the repository root on Linux x86-64 with
[wasm.sh](../../rustlibs/codemode/bench/wasm.sh). Provide a QuickJS-NG checkout
containing v0.18.0 commit `d7215b0ad3fc2c562e8317fd9bca058fd4863804`. The
script archives that exact commit, adapts two calls in the copied bridge, and
compares the new `-Os` image byte-for-byte with the embedded asset.

```sh
bash rustlibs/codemode/bench/wasm.sh /path/to/quickjs /path/to/wasi-sdk-27.0
```

The recorded toolchain is CMake 3.28.3, WASI SDK 27.0 for Linux x86-64
(Clang 20.1.8), and Debian Binaryen 108 (`wasm-opt` on `PATH`).

| Toolchain asset | SHA-256 |
|---|---|
| `wasi-sdk-27.0-x86_64-linux.tar.gz` | `b7d4d944c88503e4f21d84af07ac293e3440b1b6210bfd7fe78e0afd92c23bc2` |
| `binaryen_108-1_amd64.deb` | `ef81caebd1cc28028cc5a3054cdebf500c3c1c6243438d224dd8c1614ff90644` |

The original binding and shipping image retain [LICENSE](LICENSE). The new
image includes QuickJS-NG and the WASI SDK sysroot and compiler runtime.
Their notices are in [LICENSE.quickjs-ng](LICENSE.quickjs-ng),
[LICENSE.wasi-libc](LICENSE.wasi-libc) (WASI SDK 27's wasi-libc commit
`3f7eb4c7d6ede4dde3c4bffa6ed14e8d656fe93f`), and
[LICENSE.compiler-rt](LICENSE.compiler-rt) (LLVM `llvmorg-20.1.8`).
