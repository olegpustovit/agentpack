#!/bin/sh
set -eu

if [ -z "${AGENTPACK_LIB_PM:-}" ]; then
    root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
    go=${GO:-go}
    target=$("$go" env GOHOSTOS)
    case $target in
        linux) filename=libap_pm.so ;;
        darwin) filename=libap_pm.dylib ;;
        windows) filename=ap_pm.dll ;;
        *) echo "PM test library is unavailable for $target" >&2; exit 1 ;;
    esac
    (cd "$root/rustlibs" && cargo build --locked -p ap_pm --target-dir target)
    AGENTPACK_LIB_PM="$root/rustlibs/target/debug/$filename"
    if [ "$target" = windows ]; then
        AGENTPACK_LIB_PM=$(cygpath -am "$AGENTPACK_LIB_PM")
    fi
    export AGENTPACK_LIB_PM
fi

exec "$@"
