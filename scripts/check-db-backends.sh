#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
repo=$(pwd)
go=${GO:-go}
case $("$go" env GOHOSTOS) in
    linux) library=libap_db.so ;;
    darwin) library=libap_db.dylib ;;
    windows) library=ap_db.dll ;;
    *) echo "Native DB qualification requires Linux, macOS, or Windows" >&2; exit 1 ;;
esac

(
    cd rustlibs
    toolchain=$(rustup show active-toolchain)
    toolchain=${toolchain%% *}
    rustup run "$toolchain" cargo t -p ap_db
    rustup run "$toolchain" cargo build --locked -p ap_db
)

set -- ./internal/state ./internal/session ./internal/obs ./internal/gateway ./internal/gateway/crew \
    ./internal/gateway/mcp ./internal/gateway/mesh ./internal/network ./internal/registry ./internal/cli
AGENTPACK_LIB_DB="$repo/rustlibs/target/debug/$library" AGENTPACK_IMPL_DB= AGENTPACK_IMPL_DB_APPLY=rust AGENTPACK_IMPL_DB_CAPTURE=rust AGENTPACK_REQUIRE_DB_FIELD_WRITE=1 CGO_ENABLED=0 \
    "$go" test -count=1 -timeout 10m "$@"
AGENTPACK_LIB_DB= AGENTPACK_IMPL_DB=go CGO_ENABLED=0 \
    "$go" test -count=1 -timeout 10m "$@"
