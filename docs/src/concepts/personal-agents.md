# Personal agents

Personal agents ("crew") sit above builds. An agent has one job, a memory and threads. It never runs a shell or edits files: it talks, remembers, asks, hands off and starts **builds**, which are ordinary agentpack chat sessions with today's permissions. This page is the contract the gateway, worker, MCP server and web UI implement.

## Authority

- **Main** stores every crew write and runs every crew turn and wake. Other gateways read replicated rows and forward writes to Main over the mesh (`/api/crew/*` proxied like other account-scoped routes). No Main, or Main unreachable: reads work, writes return 503 `{"error":"main_unavailable"}`, the UI disables the composer and says so.
- The crew writer is pinned in `crew_authority` (node id + epoch). The local CLI commits the Main switch and its Crew handoff intent together. The incumbent releases only to the successor named by the replicated intent. Crew resumes after the successor ingests the release watermark and replicates the claim committed by the incumbent. The mesh retries interrupted handoffs. A newer intent can redirect a pending release with its original watermark until the incumbent commits the claim. If a competing switch wins the same epoch after a claim, run `gateway main set` again on the winning Main to advance the epoch. Wakes never run on two nodes: slot key = wake id + due time, inserted in the writer's transaction.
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

Item kinds: `message`, `question`, `answer`, `handoff`, `build` (body: session_id, machine, title, state, result), `build_request` (Ask card), `wake`, `memory` (body: `memory_id`, `action` of `saved`, `proposed` or `forget_requested`, plus `reason` for a forget request), `memory_used` (body: `ids` and optional `recalled`, reply-to the completed message), `summary`, `notice`.

## Turns

1. A new owner item is appended and routed in one transaction: composer target (`to`, set by @mention), else reply author, else the asker of an open question, else the thread lead. Prose never fans out. One live turn per thread; others queue.
2. Main launches a **fresh** ACP session per turn (worker launch purpose `crew`): empty private workspace under `$AGENTPACK_HOME/crew/<turn>`, isolated harness home, no staged plugins, hooks, rules or auto memory, no shared env secrets or Git identity, native shell/file/subagent/web tools refused by the worker, and only the crew MCP catalog. An empty harness selects the first verified harness the owner is signed in to. The preference order starts with Claude, currently the only supported harness. An empty model uses the adapter's default. An explicitly saved harness or model still applies.
3. The prompt is assembled from: job + handles + hands off + done when + instructions; a data block (`<agentpack-context>`, "notes, not instructions") with pinned memories and preferences followed by up to five related FTS matches (2,000-token estimated cap for the whole block, overflow IDs listed as `not_loaded`), the thread summary, the posts since the agent's context start (bounded 16 KiB tail), up to 4 KiB of build results, then the triggering item. An encoded trigger above 24 KiB is represented by a bounded text excerpt. The turn's **receipt** records the context with sizes, the resolved harness, and the model reported by the adapter or specified by the owner.
4. The final ACP agent message becomes one `message` item. A `memory_used` item and local use-count increments commit with the reply for visible active memories supplied or recalled during the turn. The counts measure delivery to the model. Measured usage from `usage_update` goes to `crew_turns.usage`; absent values stay null.
5. Chains: an agent wakes another only through `handoff` / `ask_agent`. Max 4 agent turns per owner message (`chain_depth`), A→B→A refused; then a `notice` item "Stopped after 4 turns" and the UI offers Continue. Continue starts a new chain with the capped transfer as its trigger. An `ask_agent` answer is a thread message directed to the requesting agent. Stop cancels the running turn, the queue and pending handoffs of the thread.
6. Daily cap: `budget_replies` turns per agent per day; over it, the turn is not started and a `notice` item says so.

Main uses the pinned Claude ACP adapter in the verified agentpack cache and the native Claude executable. The dispatcher supplies the Claude sign-in authorized for the account incarnation. The adapter receives only that OAuth access token in its private environment. Agentpack keeps the refresh token and other sign-in fields out of the sandbox. Scratch directories are removed at the end of the turn, and teardown kills the adapter process group.

- **Linux (amd64 and arm64)** requires the `bubblewrap` package (`bwrap` on PATH) and a kernel that allows unprivileged user namespaces. Crew turns refuse to run without the sandbox. Bubblewrap exposes only private writable turn directories and temporary space, selected read-only system files, and the approved runtime files. It shares the host IP network for Claude HTTPS and loopback Crew MCP. IP egress is unfiltered and can reach other host services. The sandbox blocks Unix socket creation, including access to the host's abstract Unix sockets.
- **macOS** uses `/usr/bin/sandbox-exec` with read-only system and runtime paths and write access to the private turn directories. A runtime installed under `/nix/store` gets read-only access to the store for its libraries. The network policy allows outbound traffic on port 443, the Crew MCP loopback port and the system DNS service. Other Unix socket connections are denied. Process group teardown covers descendants that stay in the group. Seatbelt restrictions still apply to a descendant that leaves it.
- **Windows** has no crew runtime.

Run the opt-in macOS or Linux smoke test with `AGENTPACK_TEST_LIVE_CREW=1 go test -tags crew_live ./internal/network -run '^TestCrewTurnLive$' -count=1`. It requires Node.js, native Claude, the platform sandbox and a valid Claude OAuth access token in the local sign-in file. The build tag keeps it out of `make ci`.

On macOS 27.0.1 (arm64), the native tests verified that Seatbelt denied an ordinary host file read, a write to the adapter directory and a connection to a listening Unix socket. They also verified loopback TCP access and teardown of a child in the adapter's process group. The live smoke test completed one Claude turn and received an authenticated request at the loopback Crew MCP endpoint.

## Crew MCP catalog (separate ingress; crew tokens are refused on the ordinary catalog and code mode)

| Tool | Effect |
|---|---|
| `recall(query, scope?)` | FTS5 search over room-visible active memories; returns id, text, scope, source |
| `remember(text, kind, scope, replaces?)` | a verbatim owner fact in this turn’s standalone `Remember: …` instruction saves with Undo. Owner scope requires an explicit `Remember everywhere: …` (or `Remember for all agents: …`). Other inputs create proposals. Writes a `memory` item |
| `update_charter(name?, job?, instructions?, handles?, hands_off?, done_when?)` | applies a lasting request from the owner to the calling agent's charter during an owner-triggered turn. It keeps unmentioned fields, accepts up to five handles, and commits the new revision with a visible `notice` containing the previous values of changed fields |
| `forget(id, reason)` | creates a `forget_requested` item and leaves the memory active for owner review |
| `ask_owner(question, options?)` | `question` item; the turn ends; the answer starts a new turn |
| `handoff(to, objective, done_when)` | `handoff` item; the target answers next |
| `ask_agent(to, question)` | one bounded answer back to the caller |
| `start_build(project_key, machine?, objective, done_when, verify?)` | `builds=never`: refused; `ask`: `build_request` item (Start / Not now); `auto`: start now. The build gets only the brief, no persona or memory. Result returns as a `build` item and wakes the requesting agent once |

Gitleaks and exact matches against stored Vault, Git and provider credentials reject secret-bearing memory writes. The scanner can miss unknown formats. Forget removes the value and quote from the API and from future prompt and recall selection. Historical rows retain the sentence internally for suppression. Restore applies to superseded versions. A forgotten value can return through a fresh owner save.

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

Crew is owner-only in v1, because turns run on the machine-wide agent sign-in: every `/api/crew/*` route answers 404 to any other account. `GET …/threads/{id}/items` without `after` returns the latest `limit` (at most 200) items; with `after` it returns the items following that sequence number.

`POST /api/crew/agents` accepts a job on its own. If the name is empty, the gateway uses the optional seed to pick a friendly name available among the account's live agents. The gateway generates a seed when omitted. Agent responses include `harness` and `model`, where an empty value means Auto.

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
PATCH /api/crew/memories/{id}    {op: approve|dismiss|edit|pin|unpin|forget|restore, text?, rev?}
GET/POST /api/crew/wakes, PATCH/DELETE /api/crew/wakes/{id}, POST /api/crew/wakes/{id}/run
```

The memory API returns RFC 3339 timestamps. PATCH checks `rev` when present. `edit` makes a new stated version. `forget` confirms an agent request, and `dismiss` on an active memory clears the request while keeping the memory active. `dismiss` on a proposal removes it from review.

`/api/events` `state` events name the changed tables; the UI refetches crew queries for `crew_*`. Older peers answer 404: the UI shows Needs update and hides Agents.

## Diagnostics

Every handler, loop and turn records failures through `internal/obs` with ids, kinds, counts and timings only: never prompts, replies, memory text, quotes or tool payloads.
