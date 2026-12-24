#!/usr/bin/env bash
# App hotfix lane: build the desktop app incrementally on this machine and swap it in here and on each HOST.
#   scripts/app-hotfix.sh [HOST...]     macOS: also swaps /Applications/Agentpack.app on those Macs over SSH
# On a Mac, only the app's two binaries and its version change; the installed bundle keeps its gateway and libraries. It is signed with the
# Developer ID so its sign-ins stay readable, but not notarized: copies over SSH do not need it, downloads do (make dmg).
# A running app keeps its old files until it is reopened. The app before the swap stays in ~/.ap-app-prev.
set -euo pipefail
cd "$(dirname "$0")/.."
started=$SECONDS
log() { printf '[app-hotfix %4ss] %s\n' "$((SECONDS - started))" "$*"; }
target=${APP_HOTFIX_TARGET:-$HOME/.cache/agentpack/app-hotfix-target}

if [[ $(uname -s) == Linux ]]; then
    make app-build APP_PROFILE=hotfix CARGO_TARGET_DIR="$target"
    install_dir=${XDG_DATA_HOME:-$HOME/.local/share}/agentpack-app
    for file in agentpack-app libpxui.so.2; do
        cp -L "$target/hotfix/$file" "$install_dir/$file.new"
        if [[ -e $install_dir/$file ]]; then cp -p "$install_dir/$file" "$install_dir/$file.prev"; fi
        mv -f "$install_dir/$file.new" "$install_dir/$file"
    done
    log "LIVE here: reopen Agentpack"
    exit 0
fi

version=${VERSION:-$(sh scripts/build-version.sh)}
version=${version#v}
if [[ ! $version =~ ^([0-9]+[.][0-9]+[.][0-9]+)([-+][0-9A-Za-z.+-]+)?$ ]]; then
    echo "Invalid release version: $version" >&2
    exit 1
fi
bundle_version=${BASH_REMATCH[1]}

sparkle=$HOME/.cache/agentpack/sparkle
[[ -d $sparkle/Sparkle.framework ]] || scripts/fetch-sparkle.sh "$sparkle"
minimum=$(plutil -extract LSMinimumSystemVersion raw -o - macos/Info.plist)
MACOSX_DEPLOYMENT_TARGET=$minimum SPARKLE_DIR=$sparkle make app-build APP_PROFILE=hotfix APP_FEATURES=sparkle \
    COUNTING=0 CARGO_TARGET_DIR="$target"
log "built"

work=$(mktemp -d "${TMPDIR:-/tmp}/ap-app-hotfix.XXXXXX")
trap 'rm -rf "$work"' EXIT
app=$work/Agentpack.app
ditto /Applications/Agentpack.app "$app"
binary=$app/Contents/MacOS/Agentpack
pxui=$app/Contents/Frameworks/libpxui.2.dylib
plutil -replace CFBundleShortVersionString -string "$bundle_version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$bundle_version" "$app/Contents/Info.plist"
cp "$target/hotfix/agentpack-app" "$binary"
cp -L "$target/hotfix/libpxui.2.dylib" "$pxui"
for file in "$binary" "$pxui"; do
    codesign --remove-signature "$file" 2>/dev/null || true
    otool -l "$file" | awk '$2 == "LC_RPATH" { found = 1 } found && $1 == "path" { sub(/^ *path /, ""); sub(/ [(]offset.*/, ""); print; found = 0 }' |
        while IFS= read -r path; do install_name_tool -delete_rpath "$path" "$file" 2>/dev/null; done
done
install_name_tool -id @rpath/libpxui.2.dylib "$pxui" 2>/dev/null
install_name_tool -add_rpath @executable_path/../Frameworks "$binary" 2>/dev/null
# The key scripts/with-apple.sh unlocked never asks; the login keychain's asks at the screen the first time.
identity=${MACOS_SIGNING_IDENTITY:-$(security find-identity -v -p codesigning | sed -n 's/^ *[0-9]*) \([0-9A-F]*\) "Developer ID Application:.*/\1/p' | head -1)}
[[ -n $identity ]] || { echo 'No Developer ID Application identity to sign with.' >&2; exit 1; }
keychain=${MACOS_SIGNING_KEYCHAIN:+--keychain $MACOS_SIGNING_KEYCHAIN}
# shellcheck disable=SC2086 # two words or none
for file in "$pxui" "$binary" "$app"; do codesign --force --options runtime --timestamp=none $keychain --sign "$identity" "$file" 2>/dev/null; done
codesign --verify --deep --strict "$app"
mkdir "$work/home"
HOME=$work/home AGENTPACK_HOME=$work/home/agentpack "$binary" --smoke >/dev/null
tar czf "$work/app.tgz" -C "$work" Agentpack.app
log "signed"

swap=scripts/hotfix/swap-app-macos.sh
# Encoded for SSH: the login shell there may be fish, which would read the script before bash does.
remote="bash -c 'eval \"\$(echo $(base64 < $swap | tr -d '\n') | base64 -d)\"'"
for host in local "$@"; do
    if [[ $host == local ]]; then run=(bash "$swap"); else run=(ssh -o BatchMode=yes -o ConnectTimeout=8 "$host" "$remote"); fi
    if "${run[@]}" <"$work/app.tgz"; then log "LIVE on $host: reopen Agentpack"; else log "FAILED on $host"; failed=1; fi
done
exit "${failed:-0}"
