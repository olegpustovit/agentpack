#!/usr/bin/env bash
set -euo pipefail

fail() { echo "$*" >&2; exit 1; }

if [[ $# != 4 || ( $1 != --unsigned && $1 != --signed-snapshot && $1 != --release ) ]]; then
    fail "Usage: $0 --unsigned|--signed-snapshot|--release VERSION GORELEASER_DIST OUTPUT_DIR"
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
gateway_pid=
cleanup() {
    if [[ -n $gateway_pid ]]; then
        kill "$gateway_pid" 2>/dev/null || true
        wait "$gateway_pid" 2>/dev/null || true
    fi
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
ditto "$sparkle/Sparkle.framework" "$framework"
cp "$sparkle/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE.txt"
mkdir -p "$app/Contents/Resources/licenses/qjs"
cp "$root"/third_party/qjs/LICENSE* "$app/Contents/Resources/licenses/qjs/"
"$root/macos/build-shell.sh" "$app/Contents/MacOS/Agentpack" "$sparkle"

for arch in amd64 arm64; do
    python3 "$root/scripts/release-native.py" extract "$dist" "$work/$arch" "darwin/$arch"
done
[[ $(xcrun lipo -archs "$work/amd64/ap") == x86_64 ]] || fail 'The darwin/amd64 archive must contain an x86_64 binary.'
[[ $(xcrun lipo -archs "$work/arm64/ap") == arm64 ]] || fail 'The darwin/arm64 archive must contain an arm64 binary.'
xcrun lipo -create "$work/amd64/ap" "$work/arm64/ap" -output "$app/Contents/MacOS/ap"
chmod 755 "$app/Contents/MacOS/ap"
cmp "$work/amd64/release-manifest.json" "$work/arm64/release-manifest.json"
cmp "$work/amd64/ui.current" "$work/arm64/ui.current"
archive_pm="agentpack-libs/pm/$(cat "$root/scripts/release-pm-version")/libap_pm.dylib"
pm=Frameworks/libap_pm.dylib
resources=$app/Contents/Resources
xcrun lipo -create "$work/amd64/$archive_pm" "$work/arm64/$archive_pm" -output "$app/Contents/$pm"
cp "$work/arm64/release-manifest.json" "$work/arm64/ui.current" "$resources/"
cp -R "$work/arm64/ui" "$resources/ui"
ln -s /Applications "$work/image/Applications"

if [[ $mode != --unsigned ]]; then
    codesign "${signing[@]}" --force --options runtime "$app/Contents/MacOS/ap"
    codesign "${signing[@]}" --force --options runtime "$app/Contents/$pm"
fi
python3 "$root/scripts/release-native.py" pin-macos-bundle "$app/Contents"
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

dmg=$work/agentpack_${version}_darwin_universal.dmg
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
[[ -s $app/Contents/Resources/licenses/qjs/LICENSE.quickjs-ng ]]
framework=$app/Contents/Frameworks/Sparkle.framework
[[ -L $framework/Versions/Current && -x $framework/Versions/B/Autoupdate ]]
for arch in x86_64 arm64; do
    xcrun lipo "$app/Contents/MacOS/Agentpack" -verify_arch "$arch"
    xcrun lipo "$app/Contents/MacOS/ap" -verify_arch "$arch"
    xcrun lipo "$app/Contents/$pm" -verify_arch "$arch"
    xcrun lipo "$framework/Versions/B/Sparkle" -verify_arch "$arch"
    linkage=$(xcrun otool -arch "$arch" -L "$app/Contents/MacOS/Agentpack")
    [[ $linkage == *'@rpath/Sparkle.framework/Versions/B/Sparkle'* ]]
done
if [[ $mode != --unsigned ]]; then
    codesign --verify --strict --all-architectures -R "$developer_id" "$app/Contents/MacOS/ap"
    codesign --verify --strict --all-architectures -R "$developer_id" "$app/Contents/$pm"
    codesign --verify --deep --strict --all-architectures -R "$developer_id" "$app"
fi
case $(uname -m) in
    arm64) pm_arch=arm64 ;;
    x86_64) pm_arch=amd64 ;;
esac
python3 "$root/scripts/release-native.py" smoke-macos-bundle "$app/Contents" "darwin/$pm_arch"
[[ $("$app/Contents/MacOS/ap" state-selfcheck) == ok ]] || fail 'The bundled CLI failed its state smoke test.'
export AGENTPACK_HOME="$work/gateway"
unset AGENTPACK_PUBLIC_URL AGENTPACK_UI
"$app/Contents/MacOS/ap" gateway sharing off >/dev/null
"$app/Contents/MacOS/ap" service run >"$work/gateway.log" 2>&1 &
gateway_pid=$!
address=
for _ in {1..30}; do
    if address=$("$app/Contents/MacOS/ap" gateway desktop-url 2>/dev/null); then break; fi
    if ! kill -0 "$gateway_pid" 2>/dev/null; then break; fi
    sleep 0.5
done
if [[ -z $address ]] || ! python3 "$root/scripts/release-native.py" ui-smoke-served "$app/Contents/Resources" "$address"; then
    cat "$work/gateway.log" >&2
    fail 'The bundled service did not serve the Agentpack web UI.'
fi
kill "$gateway_pid"
wait "$gateway_pid"
gateway_pid=
# The read-only volume can still be busy briefly after the gateway exits.
hdiutil detach "$mount" || hdiutil detach -force "$mount"
mounted=false
mv -f "$dmg" "$output/"
