#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 3 || $(uname -s) != Darwin ]]; then
    echo 'Usage on macOS: MACOS_NOTARY_TEAM_ID=TEAM_ID hardened-macos.sh DYLIB RUST_FIXTURE GO_FIXTURE' >&2
    exit 2
fi
[[ $MACOS_NOTARY_TEAM_ID =~ ^[A-Z0-9]{10}$ ]]
arch=$(uname -m)
if [[ $(sysctl -in sysctl.proc_translated) == 1 ]]; then
    echo 'Run qualification on a native macOS runner.' >&2
    exit 1
fi
requirement="=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$MACOS_NOTARY_TEAM_ID\""

for asset in "$@"; do
    [[ $(xcrun lipo -archs "$asset") == "$arch" ]]
    codesign --verify --strict --all-architectures -R "$requirement" "$asset"
    signature=$(codesign --display --verbose=4 "$asset" 2>&1)
    grep -Eq 'flags=0x[[:xdigit:]]+[(][^)]*runtime[^)]*[)]' <<< "$signature"
    grep -Eq '^Timestamp=.' <<< "$signature"
    entitlements=$(codesign --display --entitlements - --xml "$asset" 2>/dev/null)
    if [[ -n $entitlements ]]; then
        plist=$(plutil -convert xml1 -o - - <<< "$entitlements")
        if grep -q '<key>' <<< "$plist"; then
            echo "Expected no entitlements on $asset" >&2
            exit 1
        fi
    fi
    hash=$(shasum -a 256 < "$asset")
    printf 'Hardened Runtime %s %s %s\n' "$arch" "${hash%% *}" "${asset##*/}"
done

sw_vers -productVersion
