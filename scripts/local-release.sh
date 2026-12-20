#!/bin/sh
# Build Rust release archives or install a qualified archive set over SSH.
#   scripts/local-release.sh [HOST...]
#   scripts/local-release.sh --install-only ARTIFACT_DIR [HOST...]
# Each HOST uses the release installer and its native archive.
set -eu
cd "$(dirname "$0")/.."
ssh() { command ssh -o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=15 -o ServerAliveCountMax=2 "$@"; }
scp() { command scp -o BatchMode=yes -o ConnectTimeout=8 -o ServerAliveInterval=15 -o ServerAliveCountMax=2 "$@"; }

# Check all target processes while the old controller can still read legacy
# peer cursors. A session-worker can run before its gateway sees any record.
check_cutover() {
    [ "${FORCE:-0}" != 1 ] || return 0
    legacy=$(python3 scripts/check-state-cutover.py) || return
    [ "$legacy" = legacy ] || return 0
    for target in "$@"; do
        platform=$(ssh "$target" uname -s 2>/dev/null) || platform=Windows
        case "$platform" in
        Windows|MINGW*|MSYS*|CYGWIN*)
            # The check script is encoded so neither OpenSSH shell can reinterpret its syntax.
            script=$(cat <<'EOF'
$ErrorActionPreference = 'Stop'
if (Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match '\s+session-worker\s*$' }) {
    throw 'Legacy session workers are still running'
}
EOF
)
            ssh "$target" "powershell -NoProfile -NonInteractive -EncodedCommand $(printf '%s' "$script" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\r\n')" || { echo "$target: cutover worker check failed" >&2; return 1; }
            ;;
        *)
            ssh "$target" /bin/sh -s <<'EOF' || { echo "$target: cutover worker check failed" >&2; return 1; }
set -eu
processes=$(ps -x -ww -o command=)
if printf '%s\n' "$processes" | grep -Eq ' session-worker[[:space:]]*$'; then
    echo "Legacy session workers are still running" >&2
    exit 1
fi
EOF
            ;;
        esac
    done
}

if [ "${1:-}" = --check-cutover-only ]; then
    shift
    check_cutover "$@"
    exit
fi

if [ "${1:-}" = --install-only ]; then
    out=$2
    shift 2
else
    out=${RUST_RELEASE_OUTPUT:-dist/local}
    : "${RUST_RELEASE_LIBRARIES:?Set RUST_RELEASE_LIBRARIES to verified independent library assets}"
    : "${RUST_RELEASE_UI:?Set RUST_RELEASE_UI to the verified standalone UI}"
    python3 scripts/rust-release.py build --version "$(sh scripts/build-version.sh)" \
        --ui "$RUST_RELEASE_UI" --libraries "$RUST_RELEASE_LIBRARIES" --output "$out"
fi

[ "$#" -gt 0 ] || exit 0
check_cutover "$@"
install_host() {
    out=$1 host=$2
    platform=$(ssh "$host" uname -sm 2>/dev/null) || {
        [ "$?" -ne 255 ] || return 1
        platform=Windows
    }
    case $platform in
        'Linux x86_64') target=linux_amd64 ;;
        'Linux aarch64') target=linux_arm64 ;;
        'Darwin x86_64') echo "$host: Intel Macs are not supported; agentpack requires Apple Silicon" >&2; return 1 ;;
        'Darwin arm64') target=darwin_arm64 ;;
        Windows|MINGW*|MSYS*|CYGWIN*) target=windows_amd64 ;;
        *) echo "$host: no archive for $platform" >&2; return 1 ;;
    esac
    extension=tar.gz
    [ "$target" != windows_amd64 ] || extension=zip
    set -- "$out"/agentpack_*_"$target"."$extension"
    [ "$#" -eq 1 ] && [ -f "$1" ] || { echo "$host: expected one $target archive" >&2; return 1; }
    archive=$1
    stage=$(mktemp -d "${TMPDIR:-/tmp}/ap-local-release.XXXXXXXX") || return
    remote=.${stage##*/}
    rmdir "$stage"
    if [ "$target" = windows_amd64 ]; then
        ssh "$host" "mkdir $remote" || return
        scp -q "$archive" "$out/checksums.txt" \
            "$out/agentpack-installer.ps1" "$host:$remote/" || return
        script=$(cat <<'EOF'
$ErrorActionPreference = 'Stop'
$env:AGENTPACK_INSTALL_ARCHIVES = Join-Path $env:USERPROFILE $env:AP_RELEASE_STAGE
$env:AGENTPACK_RESTART_SERVICE = '1'
try {
    & (Join-Path $env:AGENTPACK_INSTALL_ARCHIVES 'agentpack-installer.ps1')
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} finally { Remove-Item -Recurse -Force -LiteralPath $env:AGENTPACK_INSTALL_ARCHIVES }
EOF
        )
        command=$(printf '$env:AP_RELEASE_STAGE = '\''%s'\''\n%s\n' "$remote" "$script" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\r\n')
        ssh "$host" "powershell -NoProfile -NonInteractive -EncodedCommand $command"
    else
        ssh "$host" "umask 077; mkdir $remote" || return
        scp -q "$archive" "$out/checksums.txt" \
            "$out/agentpack-installer.sh" "$host:$remote/" || return
        ssh "$host" /bin/sh -s "$remote" <<'EOF'
set -eu
export AGENTPACK_INSTALL_ARCHIVES="$HOME/$1" AGENTPACK_RESTART_SERVICE=1
trap 'rm -rf -- "$AGENTPACK_INSTALL_ARCHIVES"' EXIT
sh "$AGENTPACK_INSTALL_ARCHIVES/agentpack-installer.sh"
EOF
    fi
}

result=0
pids=""
hosts=""
wait_for_batch() {
    set -- $hosts
    for pid in $pids; do
        if ! wait "$pid"; then
            echo "$1: installation failed" >&2
            result=1
        fi
        shift
    done
    pids=""
    hosts=""
}
pending=0
for host in "$@"; do
    install_host "$out" "$host" &
    pids="$pids $!"
    hosts="$hosts $host"
    pending=$((pending + 1))
    if [ "$pending" -eq 4 ]; then
        wait_for_batch
        pending=0
    fi
done
wait_for_batch
exit "$result"
