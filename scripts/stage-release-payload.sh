#!/bin/sh
set -eu

payload=.release-assets/payload
if [ -n "${AGENTPACK_SMOKED_DIR:-}" ]; then
    test -f "$payload/release-manifest.json"
    test -f "$payload/ui.current"
    exit 0
fi
rm -rf "$payload"
python3 scripts/release-native.py stage "${AGENTPACK_RELEASE_PM_ASSETS:-.release-assets/pm-input}" "$payload"
if [ -n "${AGENTPACK_RELEASE_UI_ROOT:-}" ]; then
    python3 scripts/release-native.py ui-copy "$AGENTPACK_RELEASE_UI_ROOT" "$AGENTPACK_RELEASE_UI_SHA256" "$payload"
else
    bun ui/scripts/bundle.ts ui/dist "$payload" --activate
fi
