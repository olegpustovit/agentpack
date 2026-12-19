#!/usr/bin/env bash
set -euo pipefail

agent=$1
reports=$2
case "$agent" in
    claude) revisions=(f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f 777d5a21c41fb014673f8f7c86db0ef182adb49c) ;;
    codex) revisions=(b69bde609006b5959e25bf2efb7b553ffa631b50 ff11d6b6e36fd35afe57af9ccb7f1de8db3e1d99
                      e6cbcd282d64669d72b327b5e750cb06dda881a8 ab51af16f98497b294961d815545e3bd6f2c1f73) ;;
    grok) revisions=(f159a5363be92f5e30a21e452a834f975cec10ab) ;;
    *) echo "Unsupported harness rollback: $agent" >&2; exit 2 ;;
esac
target=$(python3 -B -c 'import runpy; print(runpy.run_path("scripts/qualify-rust-host.py")["native_target"]())')
os=${target%/*}
arch=${target#*/}
crate="ap_harness_$agent"
case "$os" in
    linux) binary="lib$crate.so" ;;
    darwin) binary="lib$crate.dylib" ;;
    windows) binary="$crate.dll" ;;
esac
hash=(shasum -a 256)
if command -v sha256sum >/dev/null; then
    hash=(sha256sum)
fi

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
for index in "${!revisions[@]}"; do
    minor=$((index + 1))
    revision=${revisions[index]}
    report="$reports/$agent-abi-1-$minor"
    source="$scratch/source-$minor"
    archive="$scratch/$agent-abi-1-$minor.tar"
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
        cargo build --locked --release -p "$crate" --target-dir target
    ) 2>&1 | tee "$report/build.log"
    library="$report/lib$crate-$os"_"$arch.${binary##*.}"
    cp "$source/rustlibs/target/release/$binary" "$library"
    "${hash[@]}" "$library" > "$report/library.sha256"
    python3 scripts/release-native.py smoke-asset "$report" "$os/$arch" "lib/harness/$agent/v0.1.0" | tee "$report/abi.txt"
    grep -F "ABI=1.$minor caps=" "$report/abi.txt" >/dev/null
    "${hash[@]}" -c "$report/library.sha256"
done
