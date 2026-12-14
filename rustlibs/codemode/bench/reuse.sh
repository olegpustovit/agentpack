#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: $0 LOCALLY_BUILT_QUICKJS_NG_WASM" >&2
    exit 2
fi

candidate=$(realpath "$1")
cd "$(git rev-parse --show-toplevel)"
mkdir -p .build
scratch=$(mktemp -d "$PWD/.build/codemode-reuse.XXXXXX")
echo "Qualification outputs: $scratch"
export CGO_ENABLED=0 GOMAXPROCS=2

go mod download github.com/FourCoreLabs/qjs
read -r version shipping < <(go list -m -f '{{.Version}} {{.Dir}}' github.com/FourCoreLabs/qjs)
if [[ $version != v0.1.2 ]]; then
    echo "reuse.patch requires FourCoreLabs/qjs v0.1.2" >&2
    exit 1
fi
sha256sum "$shipping/qjs.wasm" "$candidate"

go test -c -p 2 -o "$scratch/shipping" ./internal/gateway/mcp
for variant in candidate shipping-reuse candidate-reuse; do
    copy=$scratch/qjs-$variant
    cp -R "$shipping" "$copy"
    chmod -R u+w "$copy"
    if [[ $variant == candidate* ]]; then
        cp "$candidate" "$copy/qjs.wasm"
    fi
    cp go.mod "$scratch/$variant.mod"
    cp go.sum "$scratch/$variant.sum"
    go mod edit -modfile="$scratch/$variant.mod" -replace=github.com/FourCoreLabs/qjs="$copy"
    if [[ $variant == *-reuse ]]; then
        patch -d "$copy" -p1 --fuzz=0 < rustlibs/codemode/bench/reuse.patch
        go test -p 2 -modfile="$scratch/$variant.mod" github.com/FourCoreLabs/qjs -run '^TestCellFunctionReentry$' -timeout 60s
    fi
    go test -c -p 2 -modfile="$scratch/$variant.mod" -o "$scratch/$variant" ./internal/gateway/mcp
done

cd internal/gateway/mcp
for variant in shipping candidate shipping-reuse candidate-reuse; do
    echo "MCP tests: $variant"
    "$scratch/$variant" -test.timeout=60s
    "$scratch/$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=60s -code-cell-cache-home="$scratch/cache-$variant" > "$scratch/$variant-prime.log"
done

forward='shipping candidate shipping-reuse candidate-reuse'
reverse='candidate-reuse shipping-reuse candidate shipping'
for order in "$forward" "$reverse" "$forward" "$reverse" "$forward"; do
    for variant in $order; do
        echo "Cold: $variant"
        "$scratch/$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=60s
        echo "Disk: $variant"
        "$scratch/$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=60s -code-cell-cache-home="$scratch/cache-$variant"
        echo "Warm: $variant"
        "$scratch/$variant" -test.run='^TestCodeCellLinearMemoryLimit$' -test.bench='^BenchmarkCodeCell$' -test.benchtime=750ms -test.timeout=60s
    done
done
