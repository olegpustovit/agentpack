#!/bin/sh
# Stop a chat's session-worker as soon as its turn is idle, so the chat restarts on the current
# binary. Use it to unblock a chat stuck on an old worker before (or instead of) shipping a fix.
#   scripts/restart-worker-when-idle.sh SESSION_ID [HOURS]
# Run it in the background on macOS with:
#   launchctl submit -l ap.restart.SESSION_ID -- /bin/sh scripts/restart-worker-when-idle.sh SESSION_ID
# (launchd restarts a job that exits, so the script removes that label when it finishes.)
set -u
session=$1
hours=${2:-3}
home=${AGENTPACK_HOME:-$HOME/.local/share/agentpack}
record=$home/network/sessions/$session/worker.json
pid=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["pid"])' "$record" 2>/dev/null) || {
    echo "no worker record at $record" >&2
    launchctl remove "ap.restart.$session" 2>/dev/null
    exit 1
}
state() { sqlite3 -readonly "$home/state.db" "select conversation_state from sessions where id='$session'"; }
i=0
while [ $i -lt $((hours * 720)) ]; do
    if [ "$(state)" != working ]; then
        sleep 3
        if [ "$(state)" != working ]; then
            kill -TERM "$pid" && echo "$(date) stopped worker $pid of $session"
            break
        fi
    fi
    sleep 5
    i=$((i + 1))
done
launchctl remove "ap.restart.$session" 2>/dev/null
exit 0
