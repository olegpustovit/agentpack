#!/usr/bin/env bash
set -euo pipefail

if [[ $# < 2 || $# > 3 ]]; then
    echo "Usage: $0 SHIPPED_MCP_TEST_BINARY SELECTABLE_MCP_TEST_BINARY [NATIVE_QUALIFICATION_LIBRARY]" >&2
    exit 2
fi

shipped=$(realpath "$1")
selectable=$(realpath "$2")
forward='shipped optimized candidate'
reverse='candidate optimized shipped'
if [[ $# == 3 ]]; then
    native=$(realpath "$3")
    forward+=' native'
    reverse="native $reverse"
fi
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
echo "Compilation caches: $scratch"
export GOMAXPROCS=2

# Run from the package directory or a scratch directory with its testdata.
run() {
    local variant=$1
    shift
    case $variant in
        shipped) AGENTPACK_CODEMODE_ENGINE=shipping "$shipped" "$@" ;;
        optimized) AGENTPACK_CODEMODE_ENGINE=shipping "$selectable" "$@" ;;
        candidate) AGENTPACK_CODEMODE=off AGENTPACK_CODEMODE_ENGINE=quickjs-ng "$selectable" "$@" ;;
        native) AGENTPACK_CODEMODE= AGENTPACK_CODEMODE_ENGINE=quickjs-ng "$selectable" "-code-test-aot-library=$native" "$@" ;;
    esac
}

for variant in $forward; do
    echo "MCP tests: $variant"
    run "$variant" -test.timeout=90s
    if [[ $variant == native ]]; then continue; fi
    run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s -code-cell-cache-home="$scratch/cache-$variant" > "$scratch/$variant-prime.log"
done

for order in "$forward" "$reverse" "$forward" "$reverse" "$forward"; do
    for variant in $order; do
        echo "Cold: $variant"
        run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s
        if [[ $variant != native ]]; then
            echo "Disk: $variant"
            run "$variant" -test.run='^$' -test.bench='^BenchmarkCodeCell$/^return$' -test.benchtime=1x -test.timeout=90s -code-cell-cache-home="$scratch/cache-$variant"
        fi
        echo "Warm: $variant"
        run "$variant" -test.run='^TestCodeCellLinearMemoryLimit$' -test.bench='^BenchmarkCodeCell$' -test.benchtime=750ms -test.timeout=90s
    done
done
