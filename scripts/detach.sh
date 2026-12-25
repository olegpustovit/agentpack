#!/bin/bash
# Run a long command outside the calling shell, so an agent's command time limit cannot kill it,
# and block on its result instead of polling a log.
#   scripts/detach.sh start NAME COMMAND [ARG...]   start it (launchd on macOS, setsid elsewhere)
#   scripts/detach.sh wait NAME [SECONDS]           block until it ends (default 540 s); prints the end
#                                                   of the log and exits with its status, or 124 on timeout
set -eu
jobs=$HOME/.cache/agentpack/jobs
mkdir -p "$jobs"
case ${1:-} in
start)
    name=$2
    shift 2
    rm -f "$jobs/$name.exit"
    {
        printf 'cd %q\nexport PATH=%q\n' "$PWD" "$PATH"
        printf '%q ' "$@"
        printf '>%q 2>&1\necho $? >%q\n' "$jobs/$name.log" "$jobs/$name.exit"
        [ "$(uname -s)" != Darwin ] || printf 'launchctl remove %q\n' "ap.job.$name"
    } >"$jobs/$name.sh"
    if [ "$(uname -s)" = Darwin ]; then
        launchctl remove "ap.job.$name" 2>/dev/null || true
        launchctl submit -l "ap.job.$name" -- /bin/bash "$jobs/$name.sh"
    else
        setsid nohup /bin/bash "$jobs/$name.sh" >/dev/null 2>&1 </dev/null &
    fi
    echo "started $name; log: $jobs/$name.log"
    ;;
wait)
    name=$2
    deadline=$(($(date +%s) + ${3:-540}))
    while [ ! -s "$jobs/$name.exit" ]; do
        if [ "$(date +%s)" -ge "$deadline" ]; then
            tail -5 "$jobs/$name.log" 2>/dev/null
            echo "still running: $name"
            exit 124
        fi
        sleep 2
    done
    tail -40 "$jobs/$name.log"
    exit "$(cat "$jobs/$name.exit")"
    ;;
*)
    echo "usage: scripts/detach.sh start NAME COMMAND [ARG...] | wait NAME [SECONDS]" >&2
    exit 2
    ;;
esac
