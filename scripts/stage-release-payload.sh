#!/bin/sh
set -eu

payload=.release-assets/payload
if [ -n "${AGENTPACK_SMOKED_DIR:-}" ]; then
    test -f "$payload/release-manifest.json"
    test -f "$payload/ui.current"
    exit 0
fi
rm -rf "$payload"
<<<<<<< HEAD
python3 scripts/release-pm.py stage "${AGENTPACK_RELEASE_PM_ASSETS:-.release-assets/pm-input}" "$payload"
bun ui/scripts/bundle.ts ui/dist "$payload" --activate
=======
python3 scripts/release-native.py stage "${AGENTPACK_RELEASE_PM_ASSETS:-.release-assets/pm-input}" "$payload"
bundle=$(bun ui/scripts/bundle.ts ui/dist "$payload")
printf '%s\n' "${bundle#ui/}" > "$payload/ui.current"
>>>>>>> 910e4ac5 (Package independent DB and harness library releases)
