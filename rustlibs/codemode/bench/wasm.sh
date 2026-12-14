#!/usr/bin/env bash
set -euo pipefail

opt=${3:--O3}
if [[ $# -lt 2 || $# -gt 3 || ( $opt != -O3 && $opt != -Os && $opt != -Oz ) ]]; then
    echo "Usage: $0 QUICKJS_NG_CHECKOUT WASI_SDK [-O3|-Os|-Oz]" >&2
    exit 2
fi

engine=$(realpath "$1")
sdk=$(realpath "$2")
revision=d7215b0ad3fc2c562e8317fd9bca058fd4863804
cd "$(git rev-parse --show-toplevel)"
mkdir -p .build
scratch=$(mktemp -d "$PWD/.build/codemode-wasm.XXXXXX")
echo "Qualification outputs: $scratch"

export CGO_ENABLED=0 GOMAXPROCS=2
go mod download github.com/FourCoreLabs/qjs
shipping=$(go list -m -f '{{.Dir}}' github.com/FourCoreLabs/qjs)
cp -R "$shipping" "$scratch/qjs"
chmod -R u+w "$scratch/qjs"
bridge=$scratch/qjs/qjswasm
mkdir "$bridge/quickjs"
git -C "$engine" archive "$revision" | tar -xf - -C "$bridge/quickjs"

# Keep the bridge ABI and adapt its calls to QuickJS-NG v0.18.0.
sed -i 's/js_module_loader(ctx, module_name, opaque)/js_module_loader(ctx, module_name, opaque, JS_UNDEFINED)/' "$bridge/eval.c"
sed -i 's/JS_IsError(ctx, val)/JS_IsError(val)/' "$bridge/helpers.c"

if [[ $opt != -O3 ]]; then
    sed -i "s/-O3/$opt/g" "$bridge/qjswasm.cmake"
fi

cmake -S "$bridge/quickjs" -B "$scratch/wasm-build" \
    -DCMAKE_TOOLCHAIN_FILE="$sdk/share/cmake/wasi-sdk.cmake" \
    -DCMAKE_PROJECT_INCLUDE="$bridge/qjswasm.cmake" \
    -DCMAKE_INTERPROCEDURAL_OPTIMIZATION=ON \
    -DCMAKE_C_FLAGS_RELEASE="$opt -DNDEBUG" \
    -DCMAKE_EXE_LINKER_FLAGS=-Wl,--max-memory=67108864 \
    -DQJS_BUILD_LIBC=ON -DQJS_BUILD_CLI_WITH_MIMALLOC=OFF
cmake --build "$scratch/wasm-build" --target qjswasm --parallel 2
wasm-opt "$opt" "$scratch/wasm-build/qjswasm" -o "$scratch/qjs/qjs.wasm"
sha256sum "$shipping/qjs.wasm" "$scratch/qjs/qjs.wasm"

cp go.mod "$scratch/candidate.mod"
cp go.sum "$scratch/candidate.sum"
go mod edit -modfile="$scratch/candidate.mod" -replace=github.com/FourCoreLabs/qjs="$scratch/qjs"
go test -c -p 2 -o "$scratch/shipping" ./internal/gateway/mcp
go test -c -p 2 -modfile="$scratch/candidate.mod" -o "$scratch/candidate" ./internal/gateway/mcp

# Run from the package directory so fixture paths match go test.
cd internal/gateway/mcp
for variant in shipping candidate; do
    echo "MCP tests: $variant"
    "$scratch/$variant" -test.timeout=60s
done

for pair in 'shipping candidate' 'candidate shipping' 'shipping candidate' 'candidate shipping' 'shipping candidate'; do
    for variant in $pair; do
        echo "Cold: $variant"
        "$scratch/$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=60s
        echo "Warm: $variant"
        "$scratch/$variant" -test.run='^TestCodeCellLinearMemoryLimit$' -test.bench='^BenchmarkCodeCell$' -test.benchtime=750ms -test.timeout=60s
    done
done
