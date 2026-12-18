#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
if [ "$#" -eq 0 ]; then
    printf '%s\n' 'usage: scripts/record-host-parity.sh TEST_REGEX [GO_PACKAGE ...]' >&2
    exit 2
fi
pattern=$1
shift
if [ "$#" -eq 0 ]; then
    set -- ./integration
fi
: "${AGENTPACK_RUST_HOST:?set AGENTPACK_RUST_HOST to an absolute candidate host path}"
export AGENTPACK_RECORD_PARITY="${AGENTPACK_RECORD_PARITY:-$PWD/testdata/parity}"
# Keep downloaded modules and test binaries cached without exposing the account home.
GOCACHE=$(go env GOCACHE)
GOMODCACHE=$(go env GOMODCACHE)
export GOCACHE GOMODCACHE
scratch=$(mktemp -d "${TMPDIR:-/tmp}/ap-parity.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
for name in HOME USERPROFILE APPDATA LOCALAPPDATA XDG_CONFIG_HOME XDG_DATA_HOME \
    XDG_CACHE_HOME XDG_STATE_HOME XDG_RUNTIME_DIR CODEX_HOME CLAUDE_CONFIG_DIR \
    CLAUDE_SECURESTORAGE_CONFIG_DIR CURSOR_CONFIG_DIR CURSOR_DATA_DIR GROK_HOME \
    OPENCODE_CONFIG_DIR OPENCODE_DATA_DIR OPENCODE_STATE_DIR PI_CONFIG_DIR \
    PI_CODING_AGENT_DIR AGY_HOME ANTIGRAVITY_HOME GEMINI_CLI_HOME GH_CONFIG_DIR \
    AGENTPACK_HOME AGENTPACK_CONTINUITY_HOME AGENTPACK_STAGING_ROOT; do
    mkdir -m 700 "$scratch/$name"
    export "$name=$scratch/$name"
done
export AGENTPACK_TEST_HOME="$scratch" AGENTPACK_ACTIVE_PROBES=0 TS_SOCKET="$scratch/none.sock"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
unset GITHUB_TOKEN GH_TOKEN CODEX_CONFIG OPENCODE_CONFIG OPENCODE_CONFIG_CONTENT \
    ANTHROPIC_API_KEY OPENAI_API_KEY XAI_API_KEY GEMINI_API_KEY CURSOR_API_KEY

# A successful go test exit alone does not distinguish an absent or skipped recorder.
status=0
go test -count=1 -timeout=60s -v -run "$pattern" "$@" > "$scratch/go.log" 2>&1 || status=$?
cat "$scratch/go.log"
[ "$status" -eq 0 ] || exit "$status"
if ! grep -Eq '^--- PASS: TestRust.*GoParity ' "$scratch/go.log"; then
    printf '%s\n' 'no Go parity test passed' >&2
    exit 1
fi
