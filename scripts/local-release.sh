#!/bin/sh
# Build agentpack for every platform on this machine and install it on machines over SSH; no GitHub.
#   scripts/local-release.sh [HOST...]
#   scripts/local-release.sh --install-only ARTIFACT_DIR [HOST...]
# Each HOST gets the binary for its `uname`, has its gateway stopped, ap (and a real agentpack file)
# replaced, and the gateway started again; Windows hosts are reached through PowerShell over OpenSSH.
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
            ssh "$target" "powershell -NoProfile -NonInteractive -EncodedCommand $(printf '%s' "$script" | iconv -f UTF-8 -t UTF-16LE | base64 -w0)" || { echo "$target: cutover worker check failed" >&2; return 1; }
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

if [ "${1:-}" = --install-host ]; then
    out=$2
    host=$3
elif [ "${1:-}" = --install-only ]; then
    out=$2
    shift 2
else
version=$(sh scripts/build-version.sh)
out=dist/local
ldflags="-s -w -X github.com/olegpustovit/agentpack/internal/cli.Version=$version"

make ui-stage
rm -rf "$out" && mkdir -p "$out"
for target in linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64; do
    os=${target%/*} arch=${target#*/} binary=$out/ap-$os-$arch
    [ "$os" = windows ] && binary=$binary.exe
    SOURCE_DATE_EPOCH=0 CGO_ENABLED=0 GOOS=$os GOARCH=$arch \
        GOCACHE="$HOME/.cache/agentpack-go/${os}_$arch" \
        go build -trimpath -ldflags "$ldflags" -o "$binary" ./cmd/agentpack
    python3 scripts/verify-smoked-binary.py "$os" "$arch" "$binary"
done
(cd "$out" && sha256sum ap-* > checksums.txt)
echo "Built $version in $out"
fi

if [ "${1:-}" != --install-host ]; then
    # Check after building, immediately before installing on the first host.
    if [ "$#" -gt 0 ]; then
        check_cutover "$@"
    fi
    result=0
    for host in "$@"; do
        if ! "$0" --install-host "$out" "$host"; then
            echo "$host: installation failed" >&2
            result=1
        fi
    done
    exit "$result"
fi

# PowerShell for Windows hosts. A running exe cannot be overwritten but can be renamed; the old
# copies are left beside it. A heredoc inside $(...) breaks bash 3.2 (macOS /bin/sh) when it holds
# quotes or backticks, so the script lives in a function.
windows_install() {
    cat <<'EOF'
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$bin = Join-Path $env:USERPROFILE '.local\bin'
$new = Join-Path $bin 'ap.exe.new'
# Like the Unix branch's `|| true`: Windows PowerShell turns any stderr line into a terminating error under Stop.
& { $ErrorActionPreference = 'Continue'; & (Join-Path $bin 'ap.exe') gateway stop *> $null }
$stamp = [guid]::NewGuid().ToString('N')
foreach ($name in 'ap.exe','agentpack.exe') {
  $path = Join-Path $bin $name
  if (Test-Path $path) { Rename-Item $path "$name.$stamp.old" } elseif ($name -eq 'agentpack.exe') { continue }
  Copy-Item $new $path
}
Remove-Item $new
& { $ErrorActionPreference = 'Continue'; & (Join-Path $bin 'ap.exe') gateway start 1> $null }
if ($LASTEXITCODE) { throw "gateway start exited $LASTEXITCODE" }
"$env:COMPUTERNAME`: $(& (Join-Path $bin 'ap.exe') --version)"
EOF
}

# Windows OpenSSH has no uname; its default shell is cmd or PowerShell.
platform=$(ssh "$host" uname -sm 2>/dev/null) || {
    if [ "$?" -eq 255 ]; then
        echo "$host: SSH unavailable" >&2
        exit 1
    fi
    platform=Windows
}
case $platform in
        "Linux x86_64") binary=ap-linux-amd64 ;;
        "Linux aarch64") binary=ap-linux-arm64 ;;
        "Darwin x86_64") binary=ap-darwin-amd64 ;;
        "Darwin arm64") binary=ap-darwin-arm64 ;;
        Windows|MINGW*|MSYS*|CYGWIN*)
            scp -q "$out/ap-windows-amd64.exe" "$host:.local/bin/ap.exe.new"
            script=$(windows_install)
            ssh "$host" "powershell -NoProfile -NonInteractive -EncodedCommand $(printf '%s' "$script" | iconv -f UTF-8 -t UTF-16LE | base64 -w0)"
            exit 0 ;;
        *) echo "$host: no binary for this platform" >&2; exit 1 ;;
esac
scp -q "$out/$binary" "$host:/tmp/ap-new"
# A host that is this machine serves the chat running this script: stopping its gateway here would end
# the ssh session between stop and start and leave the gateway down. It gets a detached restart instead.
self=0
[ "$(ssh "$host" hostname)" != "$(hostname)" ] || { self=1; echo "$host: this machine; restarting its gateway detached" >&2; }
ssh "$host" env SELF=$self /bin/sh -s <<'EOF'
set -eu
bin=$HOME/.local/bin
[ "$SELF" = 1 ] || "$bin/ap" gateway stop >/dev/null 2>&1 || true
for name in ap agentpack; do
    # agentpack is replaced only where the installer left a real file, not a link to ap.
    if [ "$name" = agentpack ] && { [ ! -f "$bin/agentpack" ] || [ -L "$bin/agentpack" ]; }; then continue; fi
    cp /tmp/ap-new "$bin/.$name.new" && chmod 755 "$bin/.$name.new" && mv -f "$bin/.$name.new" "$bin/$name"
done
rm -f /tmp/ap-new
# A login shell gives the gateway the PATH its chat agents need (node from a nix or nvm profile).
if [ "$SELF" = 1 ]; then
    # restart-after-update retries the service and falls back to a detached gateway; wait until it answers.
    "${SHELL:-/bin/sh}" -lc '"$HOME/.local/bin/ap" gateway restart' >/dev/null
    sleep 5
    i=0; until "$bin/ap" gateway status >/dev/null 2>&1; do i=$((i+1)); [ "$i" -lt 60 ] || { echo "gateway did not come back" >&2; exit 1; }; sleep 1; done
else
    "${SHELL:-/bin/sh}" -lc '"$HOME/.local/bin/ap" gateway start' >/dev/null
fi
printf '%s: %s\n' "$(hostname)" "$("$bin/ap" --version)"
EOF
