#!/usr/bin/env bash
set -Eeuo pipefail
umask 077

upload="$1"
expected="$2"
archive="$3"
legacy_ready_seconds=600
[[ "$upload" =~ ^/tmp/agentpack-deploy\.[A-Za-z0-9]{8}$ && "$expected" =~ ^[a-f0-9]{64}$ && "$archive" =~ ^agentpack_[0-9][0-9A-Za-z.+-]*_linux_arm64[.]tar[.]gz$ ]]
[[ "$(uname -s)" == Linux && "$(uname -m)" == aarch64 ]]
for tool in systemctl loginctl curl sha256sum flock install; do command -v "$tool" >/dev/null; done
[[ "$(loginctl show-user "$(id -u)" -p Linger --value)" == yes ]] || {
  echo 'Enable persistent user services once: sudo loginctl enable-linger "$USER"' >&2; exit 1;
}
base="$HOME/.local/lib/agentpack"
state="$HOME/.local/share/agentpack-gateway"
unit="$HOME/.config/systemd/user/agentpack-gateway.service"
install -d -m 0700 "$base" "$state" "$(dirname "$unit")"
exec 9>"$base/deploy.lock"
flock -n 9 || { echo 'Another Agentpack deployment is running.' >&2; exit 1; }
work="$(mktemp -d "$base/install.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
printf '%s  %s\n' "$expected" "$upload/$archive" | sha256sum --check --status
AGENTPACK_INSTALL_ARCHIVES="$upload" AGENTPACK_INSTALL_DIR="$work/release" \
    AGENTPACK_RESTART_SERVICE=0 AGENTPACK_VERSION= sh "$upload/agentpack-installer.sh" --quiet
current="$base/current"
previous=
if [[ -L $current ]]; then previous=$(readlink "$current"); fi
release="$base/release-$expected"
if [[ -d $release ]]; then
  cmp "$work/release/ap" "$release/ap"
  cmp "$work/release/release-manifest.json" "$release/release-manifest.json"
else
  mv -T "$work/release" "$release"
fi
AGENTPACK_HOME="$state" "$release/ap" verify-installed >/dev/null
cutover=$(AGENTPACK_HOME="$state" "$release/ap" state-cutover-status)
case "$cutover" in
  current) ready_seconds=30 ;;
  legacy) ready_seconds="$legacy_ready_seconds" ;;
  *) echo 'Could not identify the gateway state schema.' >&2; exit 1 ;;
esac
# ap gateway/service commands recognise this unit by its Description and never rewrite it.
cat >"$work/agentpack-gateway.service" <<'UNIT'
[Unit]
Description=Agentpack public gateway
After=network-online.target

[Service]
Type=simple
WorkingDirectory=%h/.local/share/agentpack-gateway
Environment="AGENTPACK_HOME=%h/.local/share/agentpack-gateway"
Environment="PATH=%h/.local/bin:%h/.bun/bin:%h/.cargo/bin:%h/.npm-global/bin:%h/.nix-profile/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
Environment=AGENTPACK_PUBLIC_URL=https://agentpack.microapps.space
ExecStart=%h/.local/lib/agentpack/current/ap gateway serve --listen 127.0.0.1:7420
Restart=on-failure
RestartSec=3
TimeoutStopSec=15
KillMode=process
UMask=0077
NoNewPrivileges=true

[Install]
WantedBy=default.target
UNIT
was_active=false
was_enabled=false
systemctl --user is-active --quiet agentpack-gateway.service && was_active=true
systemctl --user is-enabled --quiet agentpack-gateway.service && was_enabled=true
if [[ -f $unit ]]; then cp -p "$unit" "$work/unit.before"; fi
rollback() {
  trap - ERR
  if ! systemctl --user stop agentpack-gateway.service; then
    echo 'Could not stop the gateway after deployment failed. Keeping the installed binary and service configuration.' >&2
    exit 1
  fi
  if [[ "$cutover" == legacy ]] &&
     [[ "$(AGENTPACK_HOME="$state" "$release/ap" state-cutover-status)" != legacy ]]; then
    echo 'Deployment failed after the state schema changed. Keeping the new binary and service configuration.' >&2
    exit 1
  fi
  echo 'Deployment failed; restoring the previous binary and service configuration.' >&2
  if [[ -n $previous ]]; then
    ln -sfn "$previous" "$work/rollback"
    mv -Tf "$work/rollback" "$current"
  else
    rm -f -- "$current"
  fi
  if [[ -f $work/unit.before ]]; then
    cp -p "$work/unit.before" "$unit"
  else
    rm -f -- "$unit"
  fi
  systemctl --user daemon-reload || true
  if "$was_active"; then systemctl --user start agentpack-gateway.service || true; fi
  if ! "$was_enabled"; then systemctl --user disable agentpack-gateway.service || true; fi
  exit 1
}
trap rollback ERR
ln -s "$release" "$work/current"
mv -Tf "$work/current" "$current"
install -m 0600 "$work/agentpack-gateway.service" "$unit"
systemctl --user daemon-reload
systemctl --user enable agentpack-gateway.service
systemctl --user restart agentpack-gateway.service
healthy=false
deadline=$((SECONDS + ready_seconds))
while (( SECONDS < deadline )); do
  if systemctl --user is-active --quiet agentpack-gateway.service && curl --fail --silent --max-time 2 -H 'Host: agentpack.microapps.space' http://127.0.0.1:7420/api/status | grep -q 'claimed'; then healthy=true; break; fi
  if systemctl --user is-failed --quiet agentpack-gateway.service; then break; fi
  sleep 1
done
if ! "$healthy"; then
  echo 'Gateway failed to become ready.' >&2
  systemctl --user status --no-pager agentpack-gateway.service >&2 || true
  false
fi
curl --fail --silent --max-time 20 https://agentpack.microapps.space/api/status | grep -q 'claimed'
trap - ERR
echo 'Gateway installed; local service and public HTTPS checked. Existing Caddy configuration retained.'
