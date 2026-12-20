#!/usr/bin/env bash
set -euo pipefail

fail() { echo "$*" >&2; exit 1; }

if [[ $# != 4 || ( $1 != --unsigned && $1 != --signed-snapshot && $1 != --release ) ]]; then
    fail "Usage: $0 --unsigned|--signed-snapshot|--release VERSION RUST_ARCHIVES OUTPUT_DIR"
fi
mode=$1
version=${2#v}
dist=$3
output=$4
[[ $version =~ ^([0-9]+[.][0-9]+[.][0-9]+)([-+][0-9A-Za-z.+-]+)?$ ]] || fail "Invalid release version: $2"
bundle_version=${BASH_REMATCH[1]}
[[ $(uname -s) == Darwin ]] || fail 'Building the macOS disk image requires macOS and Xcode command line tools.'

if [[ $mode != --unsigned ]]; then
    : "${MACOS_SIGNING_IDENTITY:?Set MACOS_SIGNING_IDENTITY to a Developer ID Application identity}"
    : "${MACOS_NOTARY_TEAM_ID:?Set MACOS_NOTARY_TEAM_ID to the Developer ID team}"
    [[ $MACOS_NOTARY_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || fail 'Invalid Developer ID team.'
    developer_id="=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$MACOS_NOTARY_TEAM_ID\""
    signing=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp)
    if [[ -n ${MACOS_SIGNING_KEYCHAIN:-} ]]; then
        signing+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
    fi
    : "${MACOS_NOTARY_PROFILE:?Set MACOS_NOTARY_PROFILE to a notarytool keychain profile}"
    notary=(--keychain-profile "$MACOS_NOTARY_PROFILE")
    if [[ -n ${MACOS_NOTARY_KEYCHAIN:-} ]]; then
        notary+=(--keychain "$MACOS_NOTARY_KEYCHAIN")
    fi
fi

root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$output"
output=$(cd "$output" && pwd)
work=$(mktemp -d "$output/.agentpack-dmg.XXXXXX")
mount=$work/mount
mounted=false
cleanup() {
    if $mounted; then
        hdiutil detach "$mount" >/dev/null || hdiutil detach -force "$mount" >/dev/null || return 1
    fi
    rm -rf "$work"
}
trap cleanup EXIT

sparkle=$work/sparkle
"$root/scripts/fetch-sparkle.sh" "$sparkle"

app=$work/image/Agentpack.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Library/LaunchAgents" "$app/Contents/Resources" \
    "$app/Contents/Frameworks" "$mount"
plist=$app/Contents/Info.plist
cp "$root/macos/Info.plist" "$plist"
plutil -replace CFBundleShortVersionString -string "$bundle_version" "$plist"
plutil -replace CFBundleVersion -string "$bundle_version" "$plist"
plutil -insert AgentpackReleaseVersion -string "$version" "$plist"
if [[ $mode != --release || $version != "$bundle_version" ]]; then
    # Keep snapshots and prerelease apps off the production update channel.
    plutil -remove SUFeedURL "$plist"
fi
bundle_id=$(plutil -extract CFBundleIdentifier raw -o - "$plist")
launch_agent=$bundle_id.desktop.gateway.plist
cp "$root/macos/$launch_agent" "$app/Contents/Library/LaunchAgents/"
plutil -lint "$plist" "$app/Contents/Library/LaunchAgents/$launch_agent"
sips -s format icns "$root/ui/public/icon-512.png" --out "$app/Contents/Resources/Agentpack.icns" >/dev/null
framework=$app/Contents/Frameworks/Sparkle.framework
ditto --arch arm64 "$sparkle/Sparkle.framework" "$framework"
cp "$sparkle/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE.txt"
"$root/macos/build-shell.sh" "$app/Contents/MacOS/Agentpack" "$sparkle"
bundle=(--version "$version" "$dist" "$app/Contents")
if [[ $mode != --unsigned ]]; then
    bundle+=(--signed)
fi
python3 "$root/scripts/rust-release.py" bundle-macos "${bundle[@]}"
ln -s /Applications "$work/image/Applications"

if [[ $mode != --unsigned ]]; then
    sparkle_code=$framework/Versions/B
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/XPCServices/Installer.xpc"
    codesign "${signing[@]}" --force --options runtime --preserve-metadata=entitlements \
        "$sparkle_code/XPCServices/Downloader.xpc"
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/Autoupdate"
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/Updater.app"
    codesign "${signing[@]}" --force --options runtime "$framework"
    codesign "${signing[@]}" --force --options runtime "$app"
    codesign --verify --deep --strict --all-architectures -R "$developer_id" "$app"
fi

dmg=$work/agentpack_${version}_darwin_arm64.dmg
if [[ $mode == --unsigned ]]; then
    dmg=${dmg%.dmg}_unsigned.dmg
elif [[ $mode == --signed-snapshot ]]; then
    dmg=${dmg%.dmg}_signed_snapshot.dmg
fi
hdiutil create -fs HFS+ -format UDZO -volname Agentpack -srcfolder "$work/image" "$dmg"
if [[ $mode != --unsigned ]]; then
    codesign "${signing[@]}" --identifier "$bundle_id.dmg" "$dmg"
    codesign --verify --strict -R "$developer_id" "$dmg"
    receipt=$work/notarization.json
    if ! xcrun notarytool submit "$dmg" "${notary[@]}" --wait --timeout 30m --output-format json > "$receipt" ||
        [[ $(plutil -extract status raw -o - "$receipt") != Accepted ]]; then
        cat "$receipt" >&2
        if id=$(plutil -extract id raw -o - "$receipt" 2>/dev/null); then
            xcrun notarytool log "$id" "${notary[@]}" >&2 || true
        fi
        fail 'Apple did not accept the disk image for notarization.'
    fi
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
    codesign --verify --strict -R "$developer_id" "$dmg"
fi

hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg"
mounted=true
app=$mount/Agentpack.app
[[ $(readlink "$mount/Applications") == /Applications ]]
[[ -f $app/Contents/Library/LaunchAgents/$launch_agent ]]
[[ -s $app/Contents/Resources/Agentpack.icns ]]
[[ -s $app/Contents/Resources/Sparkle-LICENSE.txt ]]
[[ -s $app/Contents/Resources/licenses/codemode/THIRD_PARTY_NOTICES.txt ]]
framework=$app/Contents/Frameworks/Sparkle.framework
[[ -L $framework/Versions/Current && -x $framework/Versions/B/Autoupdate ]]
for binary in "$app/Contents/MacOS/"* "$app/Contents/Frameworks/"libap_*.dylib \
    "$framework/Versions/B/Sparkle" "$framework/Versions/B/Autoupdate" \
    "$framework/Versions/B/Updater.app/Contents/MacOS/"* \
    "$framework/Versions/B/XPCServices/"*.xpc/Contents/MacOS/*; do
    [[ $(file -b "$binary") == 'Mach-O 64-bit '*arm64* ]] || fail "Expected an ARM64 Mach-O: $binary"
done
linkage=$(xcrun otool -L "$app/Contents/MacOS/Agentpack")
[[ $linkage == *'@rpath/Sparkle.framework/Versions/B/Sparkle'* ]]
if [[ $mode != --unsigned ]]; then
    codesign --verify --strict --all-architectures -R "$developer_id" "$app/Contents/MacOS/ap"
    for library in "$app/Contents/Frameworks/"libap_*.dylib; do
        codesign --verify --strict --all-architectures -R "$developer_id" "$library"
    done
    codesign --verify --deep --strict --all-architectures -R "$developer_id" "$app"
fi
python3 "$root/scripts/rust-release.py" smoke-macos-bundle --version "$version" "$app/Contents"
# The read-only volume can still be busy briefly after the gateway exits.
hdiutil detach "$mount" || hdiutil detach -force "$mount"
mounted=false
mv -f "$dmg" "$output/"
