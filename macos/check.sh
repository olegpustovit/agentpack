#!/bin/bash
set -euo pipefail

if [[ $# -gt 1 ]]; then
    echo "usage: $0 [SPARKLE_DIST_DIR]" >&2
    exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
plist=$root/macos/Info.plist
agent_plist=$root/macos/space.microapps.agentpack.desktop.gateway.plist
target_dir=${CARGO_TARGET_DIR:-$root/rustlibs/target}
target_dir=$(mkdir -p "$target_dir" && cd "$target_dir" && pwd)

plutil -lint "$plist" "$agent_plist"
[[ $(plutil -extract CFBundleExecutable raw -o - "$plist") == Agentpack ]]
[[ $(plutil -extract CFBundleURLTypes.0.CFBundleTypeRole raw -o - "$plist") == Editor ]]
[[ $(plutil -extract CFBundleURLTypes.0.CFBundleURLSchemes.0 raw -o - "$plist") == agentpack ]]
minimum=$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")
[[ $minimum == 15.0 ]]
[[ $(plutil -extract Label raw -o - "$agent_plist").plist == "$(basename "$agent_plist")" ]]
[[ $(plutil -extract BundleProgram raw -o - "$agent_plist") == Contents/MacOS/ap ]]
[[ $(plutil -extract ProgramArguments.1 raw -o - "$agent_plist") == service ]]
[[ $(plutil -extract ProgramArguments.2 raw -o - "$agent_plist") == run ]]

features=
if [[ $# == 1 ]]; then
    export SPARKLE_DIR=$(cd "$1" && pwd)
    features=sparkle
fi
MACOSX_DEPLOYMENT_TARGET="$minimum" make -C "$root" app-build \
    CARGO_TARGET_DIR="$target_dir" APP_PROFILE=app APP_FEATURES="$features" COUNTING=0
binary=$target_dir/app/agentpack-app
[[ $(file -b "$binary") == 'Mach-O 64-bit executable arm64'* ]]
[[ $(file -Lb "$target_dir/app/libpxui.2.dylib") == 'Mach-O 64-bit dynamically linked shared library arm64'* ]]
linkage=$(xcrun otool -L "$binary")
[[ $linkage == *'@rpath/libpxui.2.dylib'* ]]
if [[ $features == sparkle ]]; then
    [[ $linkage == *'@rpath/Sparkle.framework/'* ]]
else
    [[ $linkage != *'Sparkle.framework/'* ]]
fi
echo 'Native app and bundle metadata checks passed'
