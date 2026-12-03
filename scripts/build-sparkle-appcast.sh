#!/usr/bin/env bash
set +x
set -euo pipefail

if [[ $# != 2 || ! $1 =~ ^v[0-9]+[.][0-9]+[.][0-9]+$ ]]; then
    echo "Usage: $0 STABLE_TAG DMG (read the Sparkle private key from stdin)" >&2
    exit 2
fi

tag=$1
name=agentpack_${tag#v}_darwin_universal.dmg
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
release=https://github.com/olegpustovit/agentpack/releases
download=$release/download/$tag
feed=$work/updates/appcast.xml
printf '%s\n' "$private_key" | "$work/sparkle/bin/generate_appcast" --ed-key-file - \
    --download-url-prefix "$download/" --link "$release/tag/$tag" --maximum-deltas 0 "$work/updates"

# Sparkle signs an enclosure only when the DMG's embedded public key matches the supplied key.
signature=$(python3 - "$feed" "$dmg" "$download/$name" "${tag#v}" <<'PY'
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
