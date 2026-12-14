#!/usr/bin/env bash
set -euo pipefail

reports=$1
os=$(go env GOHOSTOS)
arch=$(go env GOHOSTARCH)
case "$os" in
    linux) binary=libap_harness_claude.so ;;
    darwin) binary=libap_harness_claude.dylib ;;
    windows) binary=ap_harness_claude.dll ;;
esac
hash=(shasum -a 256)
if command -v sha256sum >/dev/null; then
    hash=(sha256sum)
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
for minor in 1 2; do
    case $minor in
        1) revision=f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f ;;
        2) revision=777d5a21c41fb014673f8f7c86db0ef182adb49c ;;
    esac
    report="$reports/claude-abi-1-$minor"
    source="$scratch/source-$minor"
    archive="$scratch/claude-abi-1-$minor.tar"
    mkdir -p "$report" "$source"
    git merge-base --is-ancestor "$revision" HEAD
    git archive --format=tar "$revision" rustlibs > "$archive"
    test "$(git get-tar-commit-id < "$archive")" = "$revision"
    printf 'revision=%s\nrustlibs_tree=%s\ntarget=%s/%s\n' \
        "$revision" "$(git rev-parse "$revision:rustlibs")" "$os" "$arch" > "$report/context.txt"
    "${hash[@]}" "$archive" | tee "$report/source.sha256"
    "${hash[@]}" -c "$report/source.sha256"
    tar -xf "$archive" -C "$source"
    (
        cd "$source/rustlibs"
        cargo build --locked --release -p ap_harness_claude --target-dir target
    ) 2>&1 | tee "$report/build.log"
    library="$report/libap_harness_claude-$os"_"$arch.${binary##*.}"
    cp "$source/rustlibs/target/release/$binary" "$library"
    "${hash[@]}" "$library" > "$report/library.sha256"
    python3 scripts/release-native.py smoke-asset "$report" "$os/$arch" lib/harness/claude/v0.1.0 | tee "$report/abi.txt"
    grep -F "ABI=1.$minor caps=" "$report/abi.txt" >/dev/null
    "${hash[@]}" -c "$report/library.sha256"
done
