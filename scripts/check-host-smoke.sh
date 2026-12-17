#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
python3 scripts/host-parity.py
go=${GO:-go}
set -- TestStateSelfcheck \
    TestGatewayAuthenticationHostAndOrigin \
    TestGatewayOwnsAndClosesStateStore \
    TestGatewayServesSessionsAndStopsDuringWorkerWrite \
    TestCommandInventory \
    TestToolInventory \
    TestRouteTableCoversMux
pattern=$(IFS='|'; printf '%s' "$*")

# go test exits successfully when -run matches no cases. Require each smoke
# case to pass so a rename or skip cannot silently remove coverage.
status=0
output=$("$go" test -count=1 -v -run "^($pattern)$" ./internal/cli ./internal/gateway ./internal/gateway/mcp 2>&1) || status=$?
printf '%s
' "$output"
if [ "$status" -ne 0 ]; then
    exit "$status"
fi
for test do
    if ! printf '%s
' "$output" | grep -Fq -- "--- PASS: $test ("; then
        printf 'Host smoke case did not pass: %s
' "$test" >&2
        exit 1
    fi
done
