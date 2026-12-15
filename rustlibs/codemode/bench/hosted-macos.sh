#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 ]]; then
    echo 'Usage: hosted-macos.sh prepare|sign|qualify MACOS_RUST_TARGET OUTPUT_DIRECTORY' >&2
    exit 2
fi
phase=$1
case "$2:$(uname -sm)" in
    'aarch64-apple-darwin:Darwin arm64') target=darwin/arm64 ;;
    'x86_64-apple-darwin:Darwin x86_64') target=darwin/amd64 ;;
    *) echo "Run $2 on its native macOS architecture." >&2; exit 2 ;;
esac
bench=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$bench/../../.." && pwd)
dir=$3
library="libap_codemode-${target//\//_}.dylib"
assets=("$library" mcp.test native.test)
checksums() { (cd "$dir" && shasum -a 256 "${assets[@]}" | LC_ALL=C sort -k 2); }
toolchain=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["toolchain"]["channel"])' "$root/rustlibs/rust-toolchain.toml")

case $phase in
    prepare)
        rustup toolchain install "$toolchain" --profile minimal
        cache=$(mktemp -d "${RUNNER_TEMP:-/tmp}/codemode-build.XXXXXX")
        trap 'rm -rf -- "$cache"' EXIT
        rustup run "$toolchain" python3 -B "$bench/release.py" prepare "$target" "$dir" "$cache"
        ;;
    sign)
        [[ -z $(git -C "$root" status --porcelain) ]]
        build=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["target"], d["source_commit"])' "$dir/build.json")
        [[ $build == "$target $(git -C "$root" rev-parse HEAD)" ]]
        cmp "$dir/UNSIGNED-SHA256SUMS" <(checksums)
        source "$root/scripts/setup-macos-signing.sh"
        "$root/scripts/sign-macos-library.sh" "$dir/$library"
        codesign --sign "$MACOS_SIGNING_IDENTITY" --keychain "$MACOS_SIGNING_KEYCHAIN" \
            --timestamp --options runtime --force "$dir/native.test" "$dir/mcp.test"
        checksums > "$dir/SIGNED-SHA256SUMS"
        printf '%s\n' "$MACOS_NOTARY_TEAM_ID" > "$dir/signing-team"
        ;;
    qualify)
        # Team ID is public signature metadata. The cert and key stay in the sign step.
        MACOS_NOTARY_TEAM_ID=$(cat "$dir/signing-team")
        export MACOS_NOTARY_TEAM_ID
        rustup run "$toolchain" python3 -B "$bench/release.py" qualify "$target" "$dir"
        rustup run "$toolchain" python3 -B "$bench/release.py" assemble "$dir/release" "$dir"
        tar -C "$dir/release" -czf "$dir/qualification.tar.gz" .
        ;;
    *) echo "Unknown qualification phase $phase" >&2; exit 2 ;;
esac
