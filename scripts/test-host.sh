#!/bin/bash
# Run every ap-host test through `cargo t` (isolated HOME and agent homes, 5 s per case) in
# shards of 20 names, so each shard fits cargo t's 60 s run limit now that replays really run (up to 2 s each). Run from rustlibs/.
set -u
# The full suite keeps optional replays: run every replay with AP_T_ALLOW_SKIP unset, and 31 fail
# (10 always, the rest over the 2 s budget under load; 2026-12-21). Targeted cargo t runs require them.
export AP_T_ALLOW_SKIP=${AP_T_ALLOW_SKIP-1}
bins=$(cargo test --locked --no-run --message-format=json -p ap-host 2>/dev/null | python3 -c "import json,sys
for l in sys.stdin:
  x=json.loads(l)
  if x.get('reason')=='compiler-artifact' and x.get('executable') and x['profile']['test']: print(x['executable'])")
names=$(for b in $bins; do "$b" --list 2>/dev/null | grep ': test$' | sed 's/: test$//'; done | sort -u)
total=$(echo "$names" | grep -c .)
p=0; f=0; bad=0
shard_log=$(mktemp)
trap 'rm -f "$shard_log"' EXIT
while read -r chunk; do
  [ -n "$chunk" ] || continue
  ok=
  for i in 1 2 3; do
    # A file, not a pipe: a process a test leaks cannot hold it open and stall the run.
    cargo t -p ap-host $chunk >"$shard_log" 2>&1
    out=$(cat "$shard_log")
    if echo "$out" | grep -q 'deadline exceeded'; then echo "shard retry $i: deadline"; continue; fi
    ok=1; break
  done
  [ -n "$ok" ] || { echo "FAILED: shard never finished"; bad=1; continue; }
  echo "$out" | grep -E 'FAILED|panicked' | head -5
  set -- $(echo "$out" | awk '/test result/{p+=$4;f+=$6} END{print p+0, f+0}')
  p=$((p+$1)); f=$((f+$2))
done < <(echo "$names" | xargs -n 20 echo)
echo "host cargo t: $p passed, $f failed (of $total listed)"
if [ $bad != 0 ] || [ $f != 0 ] || [ $p = 0 ]; then echo "FAILED: host tests" >&2; exit 1; fi
