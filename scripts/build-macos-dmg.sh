#!/usr/bin/env bash
set -euo pipefail

fail() { echo "$*" >&2; exit 1; }

if [[ $# != 4 || ( $1 != --bundle && $1 != --unsigned && $1 != --signed-snapshot && $1 != --release ) ]]; then
    fail "Usage: $0 --bundle|--unsigned|--signed-snapshot|--release VERSION RUST_ARCHIVES OUTPUT_DIR"
fi
mode=$1
version=${2#v}
dist=$3
output=$4
[[ $version =~ ^([0-9]+[.][0-9]+[.][0-9]+)([-+][0-9A-Za-z.+-]+)?$ ]] || fail "Invalid release version: $2"
bundle_version=${BASH_REMATCH[1]}
[[ $(uname -s) == Darwin ]] || fail 'Building the macOS disk image requires macOS and Xcode command line tools.'

signed=true
if [[ $mode == --unsigned || $mode == --bundle ]]; then
    signed=false
fi

if $signed; then
    : "${MACOS_SIGNING_IDENTITY:?Set MACOS_SIGNING_IDENTITY to a Developer ID Application identity}"
    : "${MACOS_NOTARY_TEAM_ID:?Set MACOS_NOTARY_TEAM_ID to the Developer ID team}"
    [[ $MACOS_NOTARY_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || fail 'Invalid Developer ID team.'
    developer_id="=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$MACOS_NOTARY_TEAM_ID\""
    signing=(--sign "$MACOS_SIGNING_IDENTITY" --timestamp)
    if [[ -n ${MACOS_SIGNING_KEYCHAIN:-} ]]; then
        signing+=(--keychain "$MACOS_SIGNING_KEYCHAIN")
    fi
    if [[ -n ${ASC_KEY_PATH:-} ]]; then
        : "${ASC_KEY_ID:?Set ASC_KEY_ID with ASC_KEY_PATH}" "${ASC_ISSUER_ID:?Set ASC_ISSUER_ID with ASC_KEY_PATH}"
        notary=(--key "$ASC_KEY_PATH" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID")
    else
        : "${MACOS_NOTARY_PROFILE:?Set MACOS_NOTARY_PROFILE to a notarytool keychain profile, or ASC_KEY_PATH, ASC_KEY_ID and ASC_ISSUER_ID}"
        notary=(--keychain-profile "$MACOS_NOTARY_PROFILE")
        if [[ -n ${MACOS_NOTARY_KEYCHAIN:-} ]]; then
            notary+=(--keychain "$MACOS_NOTARY_KEYCHAIN")
        fi
    fi
fi

root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-python3}
target_dir=${CARGO_TARGET_DIR:-$root/rustlibs/target}
target_dir=$(mkdir -p "$target_dir" && cd "$target_dir" && pwd)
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

sparkle=${SPARKLE_DIR:-$work/sparkle}
if [[ -z ${SPARKLE_DIR:-} ]]; then
    "$root/scripts/fetch-sparkle.sh" "$sparkle"
fi
sparkle=$(cd "$sparkle" && pwd)

rpaths() {
    xcrun otool -l "$1" | awk '$1 == "cmd" && $2 == "LC_RPATH" { found = 1 }
        found && $1 == "path" { sub(/^[[:space:]]*path /, ""); sub(/ [(]offset [0-9]+[)]$/, ""); print; found = 0 }'
}

sparkle_binaries() {
    local code=$1/Versions/B
    printf '%s\n' "$code/Sparkle" "$code/Autoupdate" "$code/Updater.app/Contents/MacOS/"* \
        "$code/XPCServices/"*.xpc/Contents/MacOS/*
}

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
sips -s format icns "$root/assets/icon-512.png" --out "$app/Contents/Resources/Agentpack.icns" >/dev/null
framework=$app/Contents/Frameworks/Sparkle.framework
ditto "$sparkle/Sparkle.framework" "$framework"
while IFS= read -r binary; do
    if [[ $(xcrun lipo -archs "$binary") != arm64 ]]; then
        xcrun lipo "$binary" -thin arm64 -output "$binary.arm64"
        chmod +x "$binary.arm64"
        mv "$binary.arm64" "$binary"
    fi
done < <(sparkle_binaries "$framework")
cp "$sparkle/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE.txt"
minimum=$(plutil -extract LSMinimumSystemVersion raw -o - "$plist")
MACOSX_DEPLOYMENT_TARGET="$minimum" SPARKLE_DIR="$sparkle" make -C "$root" app-build \
    CARGO_TARGET_DIR="$target_dir" APP_PROFILE=app APP_FEATURES=sparkle COUNTING=0
CARGO_TARGET_DIR="$target_dir" bash "$root/scripts/check-app-deps.sh"
app_binary=$app/Contents/MacOS/Agentpack
pxui=$app/Contents/Frameworks/libpxui.2.dylib
cp "$target_dir/app/agentpack-app" "$app_binary"
cp -L "$target_dir/app/libpxui.2.dylib" "$pxui"
for binary in "$app_binary" "$pxui"; do
    codesign --remove-signature "$binary" 2>/dev/null || true
    while IFS= read -r path; do
        xcrun install_name_tool -delete_rpath "$path" "$binary"
    done < <(rpaths "$binary")
done
xcrun install_name_tool -id @rpath/libpxui.2.dylib "$pxui"
xcrun install_name_tool -add_rpath @executable_path/../Frameworks "$app_binary"
bundle=(--version "$version" "$dist" "$app/Contents")
if $signed; then
    bundle+=(--signed)
fi
"$python" "$root/scripts/rust-release.py" bundle-macos "${bundle[@]}"

if $signed; then
    sparkle_code=$framework/Versions/B
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/XPCServices/Installer.xpc"
    codesign "${signing[@]}" --force --options runtime --preserve-metadata=entitlements \
        "$sparkle_code/XPCServices/Downloader.xpc"
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/Autoupdate"
    codesign "${signing[@]}" --force --options runtime "$sparkle_code/Updater.app"
    codesign "${signing[@]}" --force --options runtime "$framework"
    codesign "${signing[@]}" --force --options runtime "$pxui"
    # Keep the qualified host and library signatures, which are sealed by the archive pins.
    for binary in "$app/Contents/Frameworks/"libap_*.dylib "$app/Contents/MacOS/ap"; do
        codesign --verify --strict --all-architectures -R "$developer_id" "$binary"
    done
    codesign "${signing[@]}" --force --options runtime "$app_binary"
    codesign "${signing[@]}" --force --options runtime "$app"
    codesign --verify --deep --strict --all-architectures -R "$developer_id" "$app"
else
    codesign --force --sign - "$pxui"
    codesign --force --sign - "$app"
fi

verify_bundle() {
    local app=$1 app_binary pxui framework binary linkage dependency
    [[ -f $app/Contents/Library/LaunchAgents/$launch_agent ]]
    [[ -s $app/Contents/Resources/Agentpack.icns ]]
    [[ -s $app/Contents/Resources/Sparkle-LICENSE.txt ]]
    [[ -s $app/Contents/Resources/licenses/codemode/THIRD_PARTY_NOTICES.txt ]]
    framework=$app/Contents/Frameworks/Sparkle.framework
    [[ -L $framework/Versions/Current && -x $framework/Versions/B/Autoupdate ]]
    app_binary=$app/Contents/MacOS/Agentpack
    pxui=$app/Contents/Frameworks/libpxui.2.dylib
    [[ ! -e $app/Contents/Resources/ui.current && ! -e $app/Contents/Resources/ui ]]
    while IFS= read -r binary; do
        [[ $(xcrun lipo -archs "$binary") == arm64 ]] || fail "Expected an ARM64 Mach-O: $binary"
    done < <(printf '%s\n' "$app/Contents/MacOS/"* "$pxui" "$app/Contents/Frameworks/"libap_*.dylib
        sparkle_binaries "$framework")
    for binary in "$app_binary" "$pxui"; do
        linkage=$(xcrun otool -L "$binary")
        while IFS= read -r dependency; do
            case "$dependency" in
                /usr/lib/*|/System/*|@rpath/Sparkle.framework/Versions/B/Sparkle|@rpath/libpxui.2.dylib) ;;
                *) fail "Unbundled dependency: $dependency in $binary" ;;
            esac
        done < <(printf '%s\n' "$linkage" | awk 'NR > 1 {print $1}')
        codesign --verify --strict "$binary"
    done
    linkage=$(xcrun otool -L "$app_binary")
    [[ $linkage == *'@rpath/Sparkle.framework/Versions/B/Sparkle'* && $linkage == *'@rpath/libpxui.2.dylib'* ]]
    [[ $(rpaths "$app_binary") == @executable_path/../Frameworks && -z $(rpaths "$pxui") ]]
    if $signed; then
        codesign --verify --strict --all-architectures -R "$developer_id" "$app/Contents/MacOS/ap"
        for library in "$app/Contents/Frameworks/"libap_*.dylib; do
            codesign --verify --strict --all-architectures -R "$developer_id" "$library"
        done
        codesign --verify --deep --strict --all-architectures -R "$developer_id" "$app"
        spctl --assess --type execute --verbose=2 "$app"
    else
        codesign --verify --deep --strict "$app"
    fi
    "$python" "$root/scripts/rust-release.py" smoke-macos-bundle --version "$version" "$app/Contents"
}

if [[ $mode == --bundle ]]; then
    verify_bundle "$app"
    "$python" "$root/scripts/rust-release.py" install-macos-app "$app" "$output/Agentpack.app" --force
    exit 0
fi

ln -s /Applications "$work/image/Applications"
dmg=$work/agentpack_${version}_darwin_arm64.dmg
if [[ $mode == --unsigned ]]; then
    dmg=${dmg%.dmg}_unsigned.dmg
elif [[ $mode == --signed-snapshot ]]; then
    dmg=${dmg%.dmg}_signed_snapshot.dmg
fi
hdiutil create -fs HFS+ -format UDZO -volname Agentpack -srcfolder "$work/image" "$dmg"
if $signed; then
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
verify_bundle "$app"
# The read-only volume can still be busy briefly after the gateway exits.
hdiutil detach "$mount" || hdiutil detach -force "$mount"
mounted=false
mv -f "$dmg" "$output/"
