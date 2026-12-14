#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 ]]; then
    echo "Usage: $0 SHIPPED_MCP_TEST_BINARY SELECTABLE_MCP_TEST_BINARY" >&2
    exit 2
fi

shipped=$(realpath "$1")
selectable=$(realpath "$2")
scratch=$(mktemp -d)
echo "Compilation caches: $scratch"
export GOMAXPROCS=2

# Run from the package directory or a scratch directory with its testdata.
run() {
    local variant=$1
    shift
    case $variant in
        shipped) AGENTPACK_CODEMODE_ENGINE=shipping "$shipped" "$@" ;;
        optimized) AGENTPACK_CODEMODE_ENGINE=shipping "$selectable" "$@" ;;
        candidate) AGENTPACK_CODEMODE_ENGINE=quickjs-ng "$selectable" "$@" ;;
    esac
}

for variant in shipped optimized candidate; do
    echo "MCP tests: $variant"
    run "$variant" -test.timeout=90s
    run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s -code-cell-cache-home="$scratch/cache-$variant" > "$scratch/$variant-prime.log"
done

for order in 'shipped optimized candidate' 'candidate optimized shipped' 'shipped optimized candidate' 'candidate optimized shipped' 'shipped optimized candidate'; do
    for variant in $order; do
        echo "Cold: $variant"
        run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s
        echo "Disk: $variant"
        run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s -code-cell-cache-home="$scratch/cache-$variant"
        echo "Warm: $variant"
        run "$variant" -test.run='^TestCodeCellLinearMemoryLimit$' -test.bench='^BenchmarkCodeCell$' -test.benchtime=750ms -test.timeout=90s
    done
done
