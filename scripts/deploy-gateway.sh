#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} == --dry-run && $# == 1 ]]; then
    cat scripts/deploy-gateway-remote.sh
    exit
fi
if [[ $# != 1 ]]; then
    echo 'Usage: scripts/deploy-gateway.sh ARCHIVE_DIR | --dry-run' >&2
    exit 2
fi
out=$1
archives=("$out"/agentpack_*_linux_arm64.tar.gz)
[[ ${#archives[@]} == 1 && -f ${archives[0]} ]]
archive=${archives[0]##*/}
[[ $archive =~ ^agentpack_[0-9][0-9A-Za-z.+-]*_linux_arm64[.]tar[.]gz$ ]]
expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$out/checksums.txt")
[[ $expected =~ ^[a-f0-9]{64}$ ]]
host=oracle-vm
upload=$(ssh -o BatchMode=yes "$host" 'umask 077; mktemp -d /tmp/agentpack-deploy.XXXXXXXX')
[[ $upload =~ ^/tmp/agentpack-deploy[.][A-Za-z0-9]{8}$ ]]
trap 'ssh -o BatchMode=yes "$host" rm -rf -- "$upload"' EXIT
scp -q -o BatchMode=yes "${archives[0]}" "$out/checksums.txt" "$out/agentpack-installer.sh" "$host:$upload/"
ssh -o BatchMode=yes "$host" /bin/bash -s -- "$upload" "$expected" "$archive" < scripts/deploy-gateway-remote.sh
