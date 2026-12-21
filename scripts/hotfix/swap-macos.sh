#!/bin/bash
# Swap in ~/.local/bin/ap.new (VERSION) and restart the gateway; roll back unless it is healthy in 90 s.
set -eu
version=$1
bin=$HOME/.local/bin
home=${AGENTPACK_HOME:-$HOME/.local/share/agentpack}
label=gui/$(id -u)/space.microapps.agentpack.gateway
healthy() {
    address=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["address"])' "$home/network/node.json" 2>/dev/null) &&
        curl -fsS --max-time 3 "http://$address/api/status" 2>/dev/null | grep -q '"claimed":true'
}
gateway() { pgrep -f "$bin/ap service run" | head -1 || true; }
chmod +x "$bin/ap.new"
"$bin/ap.new" --version | grep -qF "$version" || { echo "ap.new is not $version" >&2; exit 1; }
old=$(gateway)
cp -p "$bin/ap" "$bin/ap.prev"
mv -f "$bin/ap.new" "$bin/ap"
launchctl kickstart -k "$label"
for _ in $(seq 45); do
    sleep 2
    pid=$(gateway)
    if [ -n "$pid" ] && [ "$pid" != "$old" ] && healthy; then
        echo "$(hostname -s): healthy on $version"
        exit 0
    fi
done
cp -p "$bin/ap.prev" "$bin/ap"
launchctl kickstart -k "$label"
echo "$(hostname -s): not healthy on $version; rolled back to $("$bin/ap" --version)" >&2
exit 1
