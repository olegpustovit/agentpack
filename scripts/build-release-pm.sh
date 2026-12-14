#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 ]]; then
    echo "usage: $0 GOOS GOARCH OUTPUT_DIRECTORY" >&2
    exit 2
fi
os=$1
arch=$2
mkdir -p "$3"
output=$(cd "$3" && pwd)
cd "$(dirname "$0")/../rustlibs"

case "$os/$arch" in
    linux/amd64) target=x86_64-unknown-linux-gnu; extension=so ;;
    linux/arm64) target=aarch64-unknown-linux-gnu; extension=so ;;
    darwin/amd64) target=x86_64-apple-darwin; extension=dylib ;;
    darwin/arm64) target=aarch64-apple-darwin; extension=dylib ;;
    windows/amd64) target=x86_64-pc-windows-msvc; extension=dll ;;
    *) echo "unsupported PM target $os/$arch" >&2; exit 2 ;;
esac
library=libap_pm.$extension
build=(cargo build --target "$target")
if [[ $os == linux ]]; then
    build=(cargo zigbuild --target "$target.2.17")
elif [[ $os == windows ]]; then
    library=ap_pm.dll
fi

args=(--locked --release -p ap_pm --target-dir target)
if [[ ${AGENTPACK_TEST_RELEASE_PM:-0} == 1 ]]; then
    cargo test "${args[@]}" --target "$target"
fi
"${build[@]}" "${args[@]}"
cp "target/$target/release/$library" "$output/libap_pm-${os}_$arch.$extension"
