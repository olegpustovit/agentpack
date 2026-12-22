#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
products=$(cd "${CARGO_TARGET_DIR:-rustlibs/target-linux}/app" && pwd)
work=$(mktemp -d)
cleanup() {
  if [[ -n ${weston_pid:-} ]]; then
    kill "$weston_pid" 2>/dev/null || true
    wait "$weston_pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
export HOME="$work/home"
export AGENTPACK_HOME="$work/agentpack"
mkdir "$HOME"
export XDG_RUNTIME_DIR="$work/runtime"
export XDG_CONFIG_HOME="$work/config"
export XDG_CACHE_HOME="$work/cache"
export XDG_DATA_HOME="$work/data"
export XDG_STATE_HOME="$work/state"
export WAYLAND_DISPLAY=agentpack
export VK_ICD_FILENAMES=${VK_ICD_FILENAMES:-/usr/share/vulkan/icd.d/lvp_icd.json}
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset DBUS_SESSION_BUS_ADDRESS LD_LIBRARY_PATH
weston --backend=headless --socket="$WAYLAND_DISPLAY" --idle-time=0 >"$work/weston.log" 2>&1 &
weston_pid=$!
for ((i = 0; i < 100; ++i)); do
  [[ -S $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY ]] && break
  sleep 0.05
done
if [[ ! -S $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY ]]; then
  cat "$work/weston.log" >&2
  exit 1
fi

printf '%s\n' '=== smoke default ==='
timeout 15 "$products/agentpack-app" --smoke
printf '%s\n' '=== session link argument ==='
timeout 15 "$products/agentpack-app" --smoke 'agentpack://sessions/fixture-node/fixture-session'
if out=$(timeout 15 "$products/agentpack-app" --smoke 'agentpack://sessions/fixture-node/..' 2>&1); then
  printf '%s\n' 'the app accepted an invalid Agentpack link' >&2
  exit 1
fi
grep -q 'Invalid Agentpack link' <<<"$out"
printf '%s\n' '=== shipping build excludes fixtures ==='
# Fixtures are a development feature since S2b; the shipping binary must refuse them.
if out=$(timeout 15 "$products/agentpack-app" --fixtures --smoke 2>&1); then
  printf '%s\n' "shipping binary accepted --fixtures: $out" >&2
  exit 1
fi
grep -q 'Fixtures require a development build' <<<"$out"
printf '%s\n' '=== shared library search ==='
mkdir "$work/bin" "$work/lib"
cp "$products/agentpack-app" "$work/bin/agentpack-app"
cp -L "$products/libpxui.so.2" "$work/bin/libpxui.so.2"
ldd "$work/bin/agentpack-app" | grep -F "libpxui.so.2 => $work/bin/libpxui.so.2"
timeout 15 "$work/bin/agentpack-app" --smoke
mv "$work/bin/libpxui.so.2" "$work/lib/libpxui.so.2"
LD_LIBRARY_PATH="$work/lib" ldd "$work/bin/agentpack-app" | grep -F "libpxui.so.2 => $work/lib/libpxui.so.2"
LD_LIBRARY_PATH="$work/lib" timeout 15 "$work/bin/agentpack-app" --smoke
printf '%s\n' '=== ldconfig library search ==='
system_library=/usr/local/lib/libpxui.so.2
cmp "$work/lib/libpxui.so.2" "$system_library"
ldconfig -p | grep -F "=> $system_library"
ldd "$work/bin/agentpack-app" | grep -F "libpxui.so.2 => $system_library"
timeout 15 "$work/bin/agentpack-app" --smoke
printf '%s\n' '=== stripped size ==='
strip -o "$work/agentpack-app.stripped" "$products/agentpack-app"
wc -c "$work/agentpack-app.stripped"
