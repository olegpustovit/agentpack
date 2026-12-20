#!/bin/bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
    echo "usage: $0 OUTPUT [SPARKLE_DIST_DIR]" >&2
    exit 2
fi
swift_flags=(-swift-version 6 -warnings-as-errors -O)
if [[ $# == 2 ]]; then
    if [[ ! -f $2/Sparkle.framework/Sparkle ]]; then
        echo "Sparkle.framework is missing from $2" >&2
        exit 1
    fi
    swift_flags+=(-D SPARKLE_UPDATES -F "$2" -framework Sparkle -Xlinker -rpath -Xlinker '@executable_path/../Frameworks')
fi
source_dir=$(cd "$(dirname "$0")" && pwd)
xcrun swiftc -target arm64-apple-macosx13.0 "${swift_flags[@]}" \
    "$source_dir/AgentpackApp.swift" "$source_dir/GatewayOrigin.swift" -o "$1"
