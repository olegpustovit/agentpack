#!/usr/bin/env bash
set +x
set -euo pipefail

usage() {
    echo "Usage: $0 [--snapshot] VERSION DMG (read the Sparkle private key from stdin)" >&2
    exit 2
}

snapshot=false
if [[ ${1:-} == --snapshot ]]; then
    snapshot=true
    shift
fi
[[ $# == 2 ]] || usage

if $snapshot; then
    [[ $1 =~ ^0[.]0[.]0-dev[.][0-9a-f]{40}$ ]] || usage
    version=0.0.0
    name=agentpack_${1}_darwin_universal_signed_snapshot.dmg
    link=https://snapshot.invalid/agentpack
    download=$link/$1
else
    [[ $1 =~ ^v[0-9]+[.][0-9]+[.][0-9]+$ ]] || usage
    version=${1#v}
    name=agentpack_${version}_darwin_universal.dmg
    release=https://github.com/olegpustovit/agentpack/releases
    link=$release/tag/$1
    download=$release/download/$1
fi
dmg_dir=$(cd "$(dirname "$2")" && pwd)
dmg=$dmg_dir/$name
[[ $(basename "$2") == "$name" && -s $dmg ]] || { echo "Expected $dmg" >&2; exit 1; }
xcrun stapler validate "$dmg"

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "$dmg_dir/.appcast.XXXXXX")
trap 'rm -rf "$work"' EXIT
"$root/scripts/fetch-sparkle.sh" "$work/sparkle"
mkdir "$work/updates"
ln "$dmg" "$work/updates/$name"
cd "$work"

unset private_key
IFS= read -r private_key || true
[[ -n $private_key ]] || { echo 'Missing Sparkle private key on stdin' >&2; exit 1; }
feed=$work/updates/appcast.xml
printf '%s\n' "$private_key" | "$work/sparkle/bin/generate_appcast" --ed-key-file - \
    --download-url-prefix "$download/" --link "$link" --maximum-deltas 0 "$work/updates"

# Sparkle signs an enclosure only when the DMG's embedded public key matches the supplied key.
signature=$(python3 - "$feed" "$dmg" "$download/$name" "$version" <<'PY'
from pathlib import Path
import sys
import xml.etree.ElementTree as ET

feed, dmg, url, version = sys.argv[1:]
sparkle = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"
items = ET.parse(feed).findall("./channel/item")
if len(items) != 1 or items[0].findtext(sparkle + "version") != version:
    sys.exit("Expected exactly one appcast item for " + version)
enclosures = items[0].findall("enclosure")
if len(enclosures) != 1:
    sys.exit("Expected exactly one appcast enclosure")
attrs = enclosures[0].attrib
signature = attrs.get(sparkle + "edSignature")
if attrs.get("url") != url or attrs.get("length") != str(Path(dmg).stat().st_size) or not signature:
    sys.exit("Expected a signed enclosure for the stapled release DMG")
print(signature)
PY
)
printf '%s\n' "$private_key" | "$work/sparkle/bin/sign_update" --verify --ed-key-file - "$dmg" "$signature"
printf '%s\n' "$private_key" | "$work/sparkle/bin/sign_update" --verify --ed-key-file - "$feed"
unset private_key
mv -f "$feed" "$dmg_dir/appcast.xml"
