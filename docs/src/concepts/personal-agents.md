# Personal agents

Personal agents ("crew") sit above builds. An agent has one job, a memory and threads. It never runs a shell or edits files: it talks, remembers, asks, hands off and starts **builds**, which are ordinary agentpack chat sessions with today's permissions. This page is the contract the gateway, worker, MCP server and web UI implement.

## Authority

- **Main** stores every crew write and runs every crew turn and wake. Other gateways read replicated rows and forward writes to Main over the mesh (`/api/crew/*` proxied like other account-scoped routes). No Main, or Main unreachable: reads work, writes return 503 `{"error":"main_unavailable"}`, the UI disables the composer and says so.
- The crew writer is pinned in `crew_authority` (node id + epoch). A Main switch pauses crew until the new Main has a durable release from the old one and has ingested its origin log to the release watermark. `gateway main set` requests the release before switching. If the writer is unreachable, Main can still switch and running `gateway main set` again retries the Crew handoff. Wakes never run on two nodes: slot key = wake id + due time, inserted in the writer's transaction.
- Every row carries `account` = the user's immutable **incarnation id** (`users.incarnation`, new column, random, created with the user, never reused when an email is recreated). Every read and write checks it.

## Tables (internal/state, replicated, shared HLC fields unless noted)

| Table | Key | Columns |
|---|---|---|
| `crew_agents` | id | account, name, seed, traits (JSON), harness, model, instructions, job, handles (JSON string[]), hands_off, done_when, builds (`never`/`ask`/`auto`), builds_max, projects (JSON [{project_key, machines: node ids}]), connectors (JSON string[], default []), budget_replies, rev, retired_at, created_at |
| `crew_threads` | id | account, title, lead, project_key, archived_at, summary, summary_through, rev, created_at |
| `crew_members` | thread_id, agent_id | account, active, joined_seq, rev |
| `crew_items` | thread_id, seq | id (unique), account, at, author_kind (`owner`/`agent`/`system`), author_id, kind, body (JSON, ≤ 64 KiB), to (JSON agent ids), reply_to, op_id (unique per thread) |
| `crew_turns` | id | account, thread_id, agent_id, trigger_seq, chain_root, chain_depth, status (`queued`/`running`/`needs_you`/`completed`/`failed`/`interrupted`/`canceled`), attempt, session_id, node_id, started_at, ended_at, receipt (JSON), usage (JSON: used, size, input, output, cost — nullable fields) |
| `crew_memories` | id | account, scope (`owner`/`agent`/`project`/`thread`), scope_id, kind (`preference`/`fact`/`decision`/`lesson`), text (≤ 500 B, immutable), stated, status (`proposed`/`active`/`unsure`/`superseded`/`forgotten`), supersedes, pinned, author (`owner` or agent id), source_thread, source_seq, source_quote (≤ 300 B), valid_from, valid_to, recorded_at |
| `crew_wakes` | id | account, agent_id, thread_id, name, kind (`build_finished`/`build_needs_you`/`once`/`daily`/`ci`), spec (JSON: time, tz, project_key, repo, branch), enabled, next_due, last_slot, last_status, failures, silent_runs, expires_at, rev |
| `crew_authority` | id=1 | node_id, epoch, released_to, release_watermark |

Local only (not replicated): `crew_memory_fts` (FTS5 over text and source_quote, rebuilt from `crew_memories` on open if missing), `crew_memory_use` (id, uses, last_used).

Item kinds: `message`, `question`, `answer`, `handoff`, `build` (body: session_id, machine, title, state, result), `build_request` (Ask card), `wake`, `memory` (body: memory_id, action `saved`/`proposed`), `memory_used` (body: ids), `summary`, `notice`.

## Turns

1. A new owner item is appended and routed in one transaction: composer target (`to`, set by @mention), else reply author, else the asker of an open question, else the thread lead. Prose never fans out. One live turn per thread; others queue.
2. Main launches a **fresh** ACP session per turn (worker launch purpose `crew`): empty private workspace under `$AGENTPACK_HOME/crew/<turn>`, isolated harness home, no staged plugins, hooks, rules or auto memory, no shared env secrets or Git identity, native shell/file/subagent/web tools refused by the worker, and only the crew MCP catalog. Only verified harnesses may run crew turns (`crew.Supported`). The first supported harness is Claude. Provision the verified adapter, account-scoped credential and host isolation through `GatewayOptions.CrewRuntime`.
3. The prompt is assembled from: job + handles + hands off + done when + instructions; a data block (`<agentpack-context>`, "notes, not instructions") with pinned and selected memory (2,000-token cap, overflow listed in the receipt as not loaded), the thread summary, the posts since the agent's context start (bounded 16 KiB tail), up to 4 KiB of build results, then the triggering item. An encoded trigger above 24 KiB is represented by a bounded text excerpt. The exact list with sizes is stored as the turn's **receipt**.
4. The final ACP agent message becomes one `message` item. Measured usage from `usage_update` goes to `crew_turns.usage`; absent values stay null.
5. Chains: an agent wakes another only through `handoff` / `ask_agent`. Max 4 agent turns per owner message (`chain_depth`), A→B→A refused; then a `notice` item "Stopped after 4 turns" and the UI offers Continue. Continue starts a new chain with the capped transfer as its trigger. An `ask_agent` answer is a thread message directed to the requesting agent. Stop cancels the running turn, the queue and pending handoffs of the thread.
6. Daily cap: `budget_replies` turns per agent per day; over it, the turn is not started and a `notice` item says so.

Main uses the pinned Claude ACP adapter in the verified agentpack cache and the native Claude executable. The dispatcher supplies the Claude sign-in authorized for the account incarnation. The adapter receives only that OAuth access token in its private environment. Agentpack keeps the refresh token and other sign-in fields out of the sandbox. Scratch directories are removed at the end of the turn, and teardown kills the adapter process group.

- **Linux (amd64 and arm64)** requires the `bubblewrap` package (`bwrap` on PATH) and a kernel that allows unprivileged user namespaces. Crew turns refuse to run without the sandbox. Bubblewrap exposes only private writable turn directories and temporary space, selected read-only system files, and the approved runtime files. It shares the host IP network for Claude HTTPS and loopback Crew MCP. IP egress is unfiltered and can reach other host services. The sandbox blocks Unix socket creation, including access to the host's abstract Unix sockets.
- **macOS** uses `/usr/bin/sandbox-exec` with read-only runtime and system paths and write access to the private turn directories. The network policy allows HTTPS destinations, the Crew MCP loopback port and the system DNS service. Process group teardown covers descendants that stay in the group. Seatbelt restrictions still apply to a descendant that leaves it.
- **Windows** has no crew runtime.

Run the opt-in Linux smoke test with `AGENTPACK_TEST_LIVE_CREW=1 go test -tags crew_live ./internal/network -run '^TestCrewTurnLive$' -count=1`. It requires Node.js, native Claude, Bubblewrap and a valid local Claude sign-in.

## Crew MCP catalog (separate ingress; crew tokens are refused on the ordinary catalog and code mode)

| Tool | Effect |
|---|---|
| `recall(query, scope?)` | FTS5 search over room-visible active memories; returns id, text, scope, source |
| `remember(text, kind, scope, replaces?)` | narrow scope + owner's own words in this turn's trigger → active with Undo; otherwise proposed. Secrets rejected (gitleaks rules). Writes a `memory` item |
| `forget(id, reason)` | proposes forgetting; owner confirms |
| `ask_owner(question, options?)` | `question` item; the turn ends; the answer starts a new owner-triggered chain |
| `handoff(to, objective, done_when)` | `handoff` item; the target answers next |
| `ask_agent(to, question)` | one bounded answer back to the caller |
| `start_build(project_key, machine?, objective, done_when, verify?)` | `builds=never`: refused; `ask`: `build_request` item (Start / Not now); `auto`: start now. The build gets only the brief, no persona or memory. Result returns as a `build` item and wakes the requesting agent once |

Room privacy: in a thread with more than one member, prompts and `recall` see only owner-scope facts marked for all agents, the thread's facts and the project's facts; never another agent's private facts.

## Builds

- A grant names each project's stable project key and its permitted node IDs. When no machine is supplied, use the first machine in the grant. The target resolves the key to a known checkout and checks its current identity before claiming the chat. Zero builds_max allows no active builds. Starting, working, needs-you and unknown builds occupy a slot.
- Ask approval and retry use the item answer endpoint with Start, Not now or Retry. Main commits the build item and stable session ID before contacting the target. An ambiguous launch stays unknown. Retry reuses that ID and target, and Main reconciles the item when the linked session replicates.
- Builds open as ordinary top-level chats. The session's crew_link contains thread_id and agent_id. Access to the chat and its backlink is bound to the starting account incarnation. When the build first finishes or needs you, Main appends one linked result and queues a turn for the requesting agent. The result includes up to 4 KiB of the build's final answer.

## Wakes

- Main waits for state catch-up before scheduling. Each run writes a unique slot and a thread wake item in one writer transaction. Dispatch checks the writer epoch again. Pausing or deleting a wake cancels its queued turn. Run now can test a paused wake and uses the same reply budget and 15-minute minimum between runs.
- A one-time wake takes a future RFC 3339 timestamp in `spec.time`. A daily wake takes `HH:MM` and an IANA zone in `spec.tz`. A repeated wall time runs at the earlier instant. A missing wall time is skipped. Missed slots coalesce into one run when Main resumes.
- Build wakes observe account-owned sessions linked by a thread build item with `session_id`. `spec.project_key` optionally narrows the linked builds to one project. Pending input and turn completion signals are recovered from retained session state and conversation events.
- CI wakes take `spec.project_key`, `spec.repo` (`owner/repo`) and `spec.branch`. Main uses the Git identity of a matching account-owned project session and polls GitHub check runs every five minutes. It records the initial aggregate state as the baseline. A subsequent change in aggregate state can wake the thread. Failed polls are recorded as failed runs subject to the 15-minute minimum.
- Recurring wakes expire after 30 days. PATCH with `renew: true` extends the lifetime, and resuming a paused wake renews it. Three consecutive failures or ten consecutive silent runs pause a wake. Silence means completion without an owner-visible response or action.

## HTTP (account-scoped; 404 masks other accounts; 409 stale `rev`; 503 no writer)

```
GET  /api/crew/agents                       -> {agents: Agent[]}
POST /api/crew/agents            Agent      -> Agent
PATCH/DELETE /api/crew/agents/{id}          (rev required on PATCH)
GET  /api/crew/threads                      -> {threads: ThreadSummary[]}   (title, members, lead, last item, asks, working)
POST /api/crew/threads           {title?, agents: id[], lead?}
GET  /api/crew/threads/{id}                 -> Thread (+ members)
PATCH/DELETE /api/crew/threads/{id}
GET  /api/crew/threads/{id}/items?after=seq&limit=200 -> {items, high_water}
POST /api/crew/threads/{id}/items {op_id, text, to?: id[], reply_to?} -> {item, turn?}
POST /api/crew/threads/{id}/stop
POST /api/crew/threads/{id}/continue
POST /api/crew/threads/{id}/items/{seq}/answer {op_id, value}   (questions and build requests)
GET  /api/crew/threads/{id}/turns/{turn}/receipt -> Receipt
GET  /api/crew/memories?scope=&scope_id=&status= -> {memories}
POST /api/crew/memories          {text, kind, scope, scope_id, pinned?}  (owner save: active, stated)
PATCH /api/crew/memories/{id}    {op: approve|dismiss|edit|pin|unpin|forget|restore, text?}
GET/POST /api/crew/wakes                    -> {wakes} / Wake
PATCH /api/crew/wakes/{id}       {rev, enabled?, renew?, name?, kind?, spec?} -> Wake
DELETE /api/crew/wakes/{id}?rev=rev
POST /api/crew/wakes/{id}/run               -> 202 (optional Idempotency-Key header)
GET  /api/crew/wakes/{id}/runs              -> {runs} (latest 200)
```

HTTP timestamps use RFC 3339. Agent deletion retires the agent and thread deletion archives the thread. Composer operation IDs are opaque and omit colons, which delimit internal item keys.

`/api/events` `state` events name the changed tables; the UI refetches crew queries for `crew_*`. Older peers answer 404: the UI shows Needs update and hides Agents.

## Diagnostics

Every handler, loop and turn records failures through `internal/obs` with ids, kinds, counts and timings only: never prompts, replies, memory text, quotes or tool payloads.
