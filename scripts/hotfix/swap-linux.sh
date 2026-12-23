#!/bin/bash
# Swap in /tmp/ap-new (VERSION) as the systemd user gateway's ap; roll back unless healthy in 90 s.
set -eu
version=$1
unit=agentpack-gateway
release=$HOME/.local/lib/agentpack/current
address=127.0.0.1:7420
if [ -e "$release" ]; then
    release=$(readlink -f "$release")
else
    # An installed command serves its own gateway on the address it recorded.
    release=$HOME/.local/bin
    address=$(sed -n 's/.*"address" *: *"\([^"]*\)".*/\1/p' "$HOME/.local/share/agentpack/network/node.json")
fi
status=${AGENTPACK_STATUS_URL:-http://$address/api/status}
healthy() { curl -fsS --max-time 3 "$status" 2>/dev/null | grep -q '"claimed":true'; }
gateway() { systemctl --user show -p MainPID --value "$unit"; }
chmod +x /tmp/ap-new
/tmp/ap-new --version | grep -qF "$version" || { echo "/tmp/ap-new is not $version" >&2; exit 1; }
old=$(gateway)
cp -p "$release/ap" "$release/ap.prev"
mv -f /tmp/ap-new "$release/ap"
systemctl --user restart "$unit"
for _ in $(seq 45); do
    sleep 2
    pid=$(gateway)
    if [ "$pid" != 0 ] && [ "$pid" != "$old" ] && healthy; then
        # The command line's own copy, where its libraries match.
        for cli in "$HOME/.local/bin/ap" "$HOME/.local/bin/agentpack"; do
            # Replacing the file the new gateway runs from would leave it unable to start its own helpers.
            [ -f "$cli" ] && ! [ "$cli" -ef "$release/ap" ] && "$release/ap" verify-installed "$HOME/.local/bin" >/dev/null || continue
            cp -p "$release/ap" "$cli.new" && mv -f "$cli.new" "$cli"
        done
        case $(readlink "/proc/$pid/exe") in *' (deleted)') echo "$(hostname -s): the gateway's own file was replaced" >&2; exit 1 ;; esac
        echo "$(hostname -s): healthy on $version"
        exit 0
    fi
done
cp -p "$release/ap.prev" "$release/ap"
systemctl --user restart "$unit"
echo "$(hostname -s): not healthy on $version; rolled back" >&2
exit 1
