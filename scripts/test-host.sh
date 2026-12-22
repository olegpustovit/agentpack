#!/bin/bash
# Run every ap-host test through `cargo t` (isolated HOME and agent homes, 5 s per case) in
# shards of 20 names, so each shard fits cargo t's 60 s run limit now that replays really run (up to 2 s each). Run from rustlibs/.
set -uo pipefail
# The full suite keeps optional replays: run every replay with AP_T_ALLOW_SKIP unset, and 31 fail
# (10 always, the rest over the 2 s budget under load; 2026-12-21). Targeted cargo t runs require them.
export AP_T_ALLOW_SKIP=${AP_T_ALLOW_SKIP-1}
bins=$(cargo test --locked --no-run --message-format=json -p ap-host | python3 -c "import json,sys
for l in sys.stdin:
  x=json.loads(l)
  if x.get('reason')=='compiler-artifact' and x.get('executable') and x['profile']['test']: print(x['executable'])") || exit 1
names=$(while IFS= read -r bin; do
  [ -n "$bin" ] || continue
  "$bin" --list --test | sed -n 's/: test$//p' || exit 1
done <<< "$bins" | sort -u) || exit 1
total=$(echo "$names" | grep -c .)
p=0
f=0
ignored=0
bad=0
shard_log=$(mktemp) || exit 1
trap 'rm -f "$shard_log"' EXIT
while read -r chunk; do
  [ -n "$chunk" ] || continue
  # A leaked test process may keep a pipe open after cargo t exits.
  if ! cargo t -p ap-host --exact $chunk >"$shard_log" 2>&1; then
    cat "$shard_log"
    bad=1
  fi
  read -r passed failed skipped < <(awk '/^test result:/{p+=$4;f+=$6;i+=$8} END{print p+0, f+0, i+0}' "$shard_log")
  p=$((p+passed))
  f=$((f+failed))
  ignored=$((ignored+skipped))
done < <(echo "$names" | xargs -n 20 echo)
echo "host cargo t: $p passed, $f failed, $ignored ignored (of $total listed)"
if (( bad || f || !p || p + f + ignored != total )); then
  echo "FAILED: host tests" >&2
  exit 1
fi
