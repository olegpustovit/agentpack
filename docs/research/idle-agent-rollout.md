# Idle agent rollout on cube-fedora

Codex adapters sleep after five idle minutes, including helpers, once the chat has completed a turn. A new Codex chat may have a native ID before the native transcript exists. Open AgentPack tasks, pending input, timers and tracked background work keep the agent running. Claude adapters follow the same rules after 30 idle minutes. A Claude chat that ever created a scheduled job, or used or received a direct native message, stays awake, because those jobs and the inbound socket belong to its process. AgentPack messages use a separate gateway path. A systemd unit started outside AgentPack may keep running independently of the chat worker.

## Before the swap

1. Get the owner's approval for the maintenance window. Keep this change separate from the Aquifer patch. Use the repository's host hotfix review and test steps and prepare a versioned candidate that matches the installed libraries. Build one target at a time with at least 4 GiB available.
2. Before the approved swap, leave chat submissions quiet and check the local rows below. Wait for working and starting chats, pending input and open tasks to clear unless the owner explicitly accepts interrupting them at the agreed time. Check an unknown state in the app. Run the check again at the swap. A snapshot cannot exclude a new submission by itself.
3. Use the Linux hotfix swap for this machine. It backs up the old binary as `ap.prev`, checks gateway health and rolls back automatically if health fails within 90 seconds. Verify the gateway is healthy and record its new PID. Test a new Codex chat with one queued prompt and confirm the native conversation ID survives sleep. Check RAM once eligible chats have had five minutes to sleep.

```bash
state_db="${AGENTPACK_HOME:-$HOME/.local/share/agentpack}/state.db"
sqlite3 -readonly "$state_db" <<'SQL'
WITH local_chats AS (
  SELECT conversation_state FROM sessions
  WHERE node_id = (SELECT node_id FROM local_node WHERE id = 1)
    AND ended_at = 0 AND closed_at = 0 AND archived_at = 0
)
SELECT coalesce(nullif(conversation_state, ''), 'unknown'), count(*)
FROM local_chats WHERE conversation_state IS NOT 'idle' GROUP BY 1;
WITH local_chats AS (
  SELECT id FROM sessions
  WHERE node_id = (SELECT node_id FROM local_node WHERE id = 1)
    AND ended_at = 0 AND closed_at = 0 AND archived_at = 0
)
SELECT 'open chat tasks', count(*) FROM agent_tasks
WHERE state IN ('submitted', 'working', 'input_required')
  AND ((role = 'out' AND from_session IN local_chats)
    OR (role = 'in' AND to_session IN local_chats));
SQL
systemctl --user show agentpack-gateway -p MainPID -p KillMode -p ActiveState
```

## What survives a restart

Two working chats stopped during the emergency restart at 15:31 EET on December 25, 2026. The kernel journal shows a memory shortage killed a Rust compiler in the gateway's service group at 15:31:26. Systemd marked the service failed with `oom-kill` and restarted it at 15:31:31. The journal confirms what triggered the restart. It does not show how each chat was interrupted.

A planned restart while the machine has enough memory should leave working chats running. Cube-fedora's installed unit uses `KillMode=process`, so a normal service restart signals only the gateway's main process. It briefly cuts client streams and leaves the existing session workers and agent processes running. The low-memory event on December 25 triggered the kernel OOM killer independently of the unit's normal stop signals. A restart during renewed memory pressure can still interrupt work. Keep the approved maintenance window and the idle check even with `KillMode=process`.

Existing workers stay on the old binary and pick up sleep on a later worker launch. If a worker also dies, its saved transcript remains readable and the next message can resume the saved native conversation. An interrupted turn or process-local job can be lost when its worker and agent die. Avoid a bulk worker restart. Use a fresh chat for the first check and let existing workers turn over normally.

If the owner wants the existing idle Codex fleet to pick up the fix, refresh those workers individually in the approved window. The repository's `scripts/restart-worker-when-idle.sh` checks the conversation state. Check for pending input, tasks, timers and background work separately before using it. After replacing a worker, reopen that chat once to verify its native history on the new binary.

## Memory after rollout

Save one snapshot immediately before the approved swap, a second one hour after the gateway is healthy, and a third under the owner's usual mix of chats and other work. Record the workload and any old workers deliberately left running with each sample so the three counts can be compared. Count native agent processes in the gateway's service group separately from adapters and session workers. The check is read-only and prints only counts.

```bash
python3 - <<'PY'
from collections import Counter
from datetime import datetime
from pathlib import Path
from subprocess import check_output

group = check_output([
    'systemctl', '--user', 'show', 'agentpack-gateway.service',
    '--property=ControlGroup', '--value',
], text=True).strip()
if not group:
    raise SystemExit('gateway service group is unavailable')
cgroup = Path('/sys/fs/cgroup') / group.lstrip('/')
pids = set((cgroup / 'cgroup.procs').read_text().split())
for path in cgroup.rglob('*/cgroup.procs'):
    try:
        pids.update(path.read_text().split())
    except FileNotFoundError:
        continue
names = {'agy', 'agent', 'claude', 'codex', 'cursor-agent', 'grok', 'omp', 'opencode'}
agents = Counter()
for pid in pids:
    try:
        stat = (Path('/proc') / pid / 'stat').read_text()
    except FileNotFoundError:
        continue
    name, rest = stat.rsplit(') ', 1)
    name = name.split('(', 1)[1]
    if name in names and rest.split()[0] != 'Z':
        agents[name] += 1
available = next(int(line.split()[1]) for line in Path('/proc/meminfo').read_text().splitlines()
                 if line.startswith('MemAvailable:'))
print(datetime.now().astimezone().isoformat(timespec='seconds'))
print(f'Available RAM MiB {available / 1024:.0f}')
print(f'Live native agents {sum(agents.values())}', dict(sorted(agents.items())))
PY
```

## Isolated checks on December 25, 2026

- Synthetic chat history was 21,020 bytes. Real Codex took 4.6 to 5.8 seconds from submitting a prompt to its first text across the isolated runs. Opening the conversation woke Codex in 1.36 to 1.48 seconds. It retained the native session ID, history marker, working folder, model, reasoning effort and mode. The staged MCP configuration matched, and a read-only test tool returned its marker before and after wake through AgentPack's execute tool.
- In one Codex run, the adapter and agent peaked at about 319 MiB of proportional memory while active. Their share was zero after sleep. The remaining worker used about 25 MiB. This is a one-chat sample. The live gateway was left unchanged.
- Real Claude took 1.8 to 1.9 seconds to first text after the isolated worker was stopped and reopened. It retained the native session ID, history marker, working folder, effective mode and MCP configuration. The read-only MCP tool passed before and after the reopen. Its previous native socket refused new connections after the process stopped. The rollout keeps Claude's socket and scheduled jobs alive by leaving Claude awake.
- Fourteen focused tests passed. They cover messages during environment fetch and native load, unconfirmed delivery, scoped cancellation, failed native load and a gateway restart with a surviving worker. If delivery cannot be confirmed, the task remains visible for a late reply. This change does not add a retry service for unconfirmed messages.

## Rollback

Before swapping, record the path the service executes and the version that goes into `ap.prev`. If health succeeds but the feature misbehaves, restore that saved executable atomically beside the current one and restart the gateway in an approved window. Leave the database and library pins alone. A running worker can still be on the newer binary after rollback. Only replace those workers individually when they are idle and have no work to lose. Use the same health and chat checks after restoring the old binary.

For the current cube-fedora service path, verify the recorded previous version before running the rollback commands.

```bash
ap_path="$HOME/.local/bin/ap"
"$ap_path.prev" --version
cp -p "$ap_path.prev" "$ap_path.rollback" &&
  mv -f "$ap_path.rollback" "$ap_path" &&
  systemctl --user restart agentpack-gateway
```
