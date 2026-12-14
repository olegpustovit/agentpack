#!/bin/sh
set -eu

payload=.release-assets/payload
if [ ! -f "$payload/release-manifest.json" ]; then
    python3 scripts/release-pm.py stage "${AGENTPACK_RELEASE_PM_ASSETS:-.release-assets/pm-input}" "$payload"
fi
if [ ! -f "$payload/ui.current" ]; then
    bundle=$(bun ui/scripts/bundle.ts ui/dist "$payload")
    printf '%s
' "${bundle#ui/}" > "$payload/ui.current"
fi
