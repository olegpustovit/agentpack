#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export XDG_RUNTIME_DIR=/tmp/agentpack-runtime
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
if command -v dbus-daemon >/dev/null; then
  eval "$(dbus-daemon --session --fork --print-pid --print-address=1 | sed -n '2p' | xargs -I{} echo export DBUS_SESSION_BUS_ADDRESS={})" || true
  if command -v at-spi-bus-launcher >/dev/null; then
    at-spi-bus-launcher --launch-immediately >/dev/null 2>&1 || true
  fi
fi

pkill weston 2>/dev/null || true
weston --backend=headless --socket=agentpack --idle-time=0 >/tmp/weston.log 2>&1 &
sleep 2
export WAYLAND_DISPLAY=agentpack
APP=rustlibs/target-linux/app
cd "$APP"
echo "=== smoke default ==="
./agentpack-app --smoke
echo "=== smoke fixtures ==="
./agentpack-app --fixtures --smoke
echo "=== system lib ==="
cp -f libpxui.so.2 /usr/local/lib/libpxui.so.2
ldconfig
rm -f libpxui.so.2
ldd ./agentpack-app | grep pxui
./agentpack-app --smoke
echo "=== stripped size ==="
strip -o /tmp/agentpack-app.stripped ./agentpack-app
wc -c /tmp/agentpack-app.stripped
