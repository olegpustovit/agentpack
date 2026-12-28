#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 4 ]]; then
    echo "usage: $0 LIBRARY OS ARCH OUTPUT_DIRECTORY" >&2
    exit 2
fi
library=$1
os=$2
arch=$3
case "$library" in
    pm|db|harness_agy|harness_claude|harness_codex|harness_cursor|harness_grok|harness_omp|harness_opencode) ;;
    *) echo "unsupported native library $library" >&2; exit 2 ;;
esac
mkdir -p "$4"
output=$(cd "$4" && pwd)
cd "$(dirname "$0")/../rustlibs"

case "$os/$arch" in
    linux/amd64) target=x86_64-unknown-linux-gnu; extension=so ;;
    linux/arm64) target=aarch64-unknown-linux-gnu; extension=so ;;
    darwin/arm64) target=aarch64-apple-darwin; extension=dylib ;;
    windows/amd64) target=x86_64-pc-windows-msvc; extension=dll ;;
    *) echo "unsupported native library target $os/$arch" >&2; exit 2 ;;
esac
crate=ap_$library
binary=lib$crate.$extension
build=(cargo build --target "$target")
if [[ $os == linux ]]; then
    build=(cargo zigbuild --target "$target.2.17")
elif [[ $os == windows ]]; then
    binary=$crate.dll
fi

args=(--locked --release -p "$crate" --target-dir target)
if [[ ${AGENTPACK_TEST_RELEASE_LIB:-0} == 1 ]]; then
    # Allocation tests measure the whole process, including other test threads.
    cargo test "${args[@]}" --target "$target" --no-fail-fast -- --test-threads=1
fi
"${build[@]}" "${args[@]}"
cp "target/$target/release/$binary" "$output/lib$crate-${os}_$arch.$extension"
