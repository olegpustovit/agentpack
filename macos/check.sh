#!/bin/bash
set -euo pipefail

if [[ $# -gt 1 ]]; then
    echo "usage: $0 [SPARKLE_DIST_DIR]" >&2
    exit 2
fi
source_dir=$(cd "$(dirname "$0")" && pwd)
agent_plist="$source_dir/space.microapps.agentpack.desktop.gateway.plist"
build_dir=$(mktemp -d)
trap 'rm -rf "$build_dir"' EXIT
for name in HOME USERPROFILE XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME XDG_STATE_HOME \
    XDG_RUNTIME_DIR CODEX_HOME CLAUDE_CONFIG_DIR GROK_HOME OPENCODE_DATA_DIR AGENTPACK_HOME; do
    mkdir "$build_dir/$name"
    export "$name=$build_dir/$name"
done

plutil -lint "$source_dir/Info.plist" "$agent_plist"
[[ $(plutil -extract CFBundleExecutable raw "$source_dir/Info.plist") == Agentpack ]]
[[ $(plutil -extract LSMinimumSystemVersion raw "$source_dir/Info.plist") == 13.0 ]]
[[ $(plutil -extract Label raw "$agent_plist").plist == "$(basename "$agent_plist")" ]]
[[ $(plutil -extract BundleProgram raw "$agent_plist") == Contents/MacOS/ap ]]
[[ $(plutil -extract ProgramArguments.1 raw "$agent_plist") == service ]]
[[ $(plutil -extract ProgramArguments.2 raw "$agent_plist") == run ]]
xcrun swiftc -swift-version 6 "$source_dir/GatewayOrigin.swift" "$source_dir/GatewayOriginChecks.swift" -o "$build_dir/origin-checks"
"$build_dir/origin-checks"
"$source_dir/build-shell.sh" "$build_dir/Agentpack"
archs=$(xcrun lipo -archs "$build_dir/Agentpack")
[[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]]
if [[ $# == 1 ]]; then
    "$source_dir/build-shell.sh" "$build_dir/Agentpack-Sparkle" "$1"
    for arch in arm64 x86_64; do
        linkage=$(xcrun otool -arch "$arch" -L "$build_dir/Agentpack-Sparkle")
        [[ $linkage == *'@rpath/Sparkle.framework/'* ]]
        load_commands=$(xcrun otool -arch "$arch" -l "$build_dir/Agentpack-Sparkle")
        [[ $load_commands == *'path @executable_path/../Frameworks '* ]]
    done
fi
echo "Desktop shell checks passed"
