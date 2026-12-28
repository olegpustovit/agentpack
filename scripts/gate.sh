#!/bin/sh
# Record and check ci-full passes by Git tree, so the same tree is never gated twice.
#   scripts/gate.sh check [COMMIT]   exit 0 when COMMIT's tree passed (no COMMIT: a clean HEAD)
#   scripts/gate.sh stamp            record a pass for a clean HEAD; a dirty tree is not recorded
set -eu
dir=$(git rev-parse --path-format=absolute --git-common-dir)/ap-gate
clean() {
    git update-index -q --refresh >/dev/null 2>&1 || true
    git diff-index --quiet HEAD -- &&
        [ -z "$(git ls-files --others --exclude-standard -- rustlibs scripts testdata .github .githooks Makefile)" ]
}
case ${1:-} in
check)
    if [ -z "${2:-}" ] && ! clean; then exit 1; fi
    tree=$(git rev-parse "${2:-HEAD}^{tree}")
    [ -f "$dir/$tree" ] || exit 1
    echo "gate: ci-full already passed for tree $(printf %.12s "$tree") ($(cat "$dir/$tree"))"
    ;;
stamp)
    if ! clean; then
        echo "gate: uncommitted changes, so this ci-full pass is not recorded"
        exit 0
    fi
    mkdir -p "$dir"
    tree=$(git rev-parse 'HEAD^{tree}')
    echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) on $(hostname -s) at $(git rev-parse --short HEAD)" >"$dir/$tree"
    echo "gate: recorded the ci-full pass for tree $(printf %.12s "$tree")"
    ;;
*)
    echo "usage: scripts/gate.sh check [COMMIT] | stamp" >&2
    exit 2
    ;;
esac
