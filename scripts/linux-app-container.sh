#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
# AP_LINUX_PLATFORM=linux/amd64 builds the other architecture under emulation, in its own container and target.
PLATFORM=${AP_LINUX_PLATFORM:-}
SUFFIX=${PLATFORM:+-${PLATFORM#linux/}}
TARGET="$ROOT/rustlibs/target-linux$SUFFIX"
NAME=${AP_LINUX_NAME:-ap-native-agentpack}$SUFFIX
IMAGE=ubuntu:24.04
if ! command -v docker >/dev/null; then echo docker missing >&2; exit 1; fi
ensure() {
  if ! docker inspect "$NAME" >/dev/null 2>&1; then
    docker create ${PLATFORM:+--platform "$PLATFORM"} --name "$NAME" -v "$ROOT:$ROOT" -w "$ROOT" "$IMAGE" sleep infinity
  fi
  docker start "$NAME" >/dev/null
  docker exec "$NAME" bash -lc '
    set -euo pipefail
    export DEBIAN_FRONTEND=noninteractive
    # The newest package pxui links: a container made before it gets it now.
    if ! dpkg -s libfontconfig-dev >/dev/null 2>&1; then
      apt-get update -qq
      apt-get install -y --no-install-recommends build-essential pkg-config curl ca-certificates git libvulkan-dev mesa-vulkan-drivers vulkan-tools vulkan-validationlayers glslang-tools spirv-tools libwayland-dev wayland-protocols libdbus-1-dev libfontconfig-dev libxkbcommon-dev weston dbus-x11 at-spi2-core
    fi
    if ! command -v rustc >/dev/null; then
      export RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
      curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
      rustup toolchain install "1.99.1-$(uname -m)-unknown-linux-gnu" -c rustfmt -c clippy
      rustup default "1.99.1-$(uname -m)-unknown-linux-gnu"
    fi
  '
}
run_in() { ensure; docker exec "$NAME" bash -lc "export CARGO_TARGET_DIR='$TARGET'; cd '$ROOT' && $*"; }
cmd="${1:-}"
shift || true
case "$cmd" in
  start) ensure ;;
  shell) ensure; docker exec -it "$NAME" bash -lc "export CARGO_TARGET_DIR='$TARGET'; cd '$ROOT'; exec bash" ;;
  exec) [ "$#" -gt 0 ] || { echo exec needs cmd >&2; exit 1; }; run_in "$@" ;;
  env)
    echo "export CARGO_TARGET_DIR=$TARGET"
    echo "export PATH=/usr/local/cargo/bin:$PATH"
    echo "export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp/agentpack-runtime}"
    echo "export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json"
    echo "export WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-agentpack}"
    ;;
  *) echo "Usage: $0 start|shell|exec|env" >&2; exit 1 ;;
esac
