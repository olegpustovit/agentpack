# Personal agents

Personal agents ("crew") sit above builds. An agent has one job, a memory and threads. It never runs a shell or edits files: it talks, remembers, asks, hands off and starts **builds**, which are ordinary agentpack chat sessions with today's permissions. This page is the contract the gateway, worker, MCP server and web UI implement.

## Authority

- **Main** stores every crew write and runs every crew turn and wake. Other gateways read replicated rows and forward writes to Main over the mesh (`/api/crew/*` proxied like other account-scoped routes). No Main, or Main unreachable: reads work, writes return 503 `{"error":"main_unavailable"}`, the UI disables the composer and says so.
- The crew writer is pinned in `crew_authority` (node id + epoch). A Main switch pauses crew until the new Main has a durable release from the old one and has ingested its origin log to the release watermark (`gateway main set` performs the handoff when the old Main is reachable). Wakes never run on two nodes: slot key = wake id + due time, inserted in the writer's transaction.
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
2. Main launches a **fresh** ACP session per turn (worker launch purpose `crew`): empty private workspace under `$AGENTPACK_HOME/crew/<turn>`, isolated harness home, no staged plugins, hooks, rules or auto memory, no shared env secrets or Git identity, native shell/file/subagent/web tools refused by the worker, and only the crew MCP catalog. Only verified harnesses may run crew turns (`crew.Supported`); v1: Claude.
3. The prompt is assembled from: job + handles + hands off + done when + instructions; a data block (`<agentpack-context>`, "notes, not instructions") with pinned memories and preferences followed by up to five related FTS matches (2,000-token estimated cap for the whole block, overflow IDs listed as `not_loaded`), the thread summary, the posts since the agent's context start (bounded 16 KiB tail), open build results; then the triggering item. The exact list with sizes is stored as the turn's **receipt**.
4. The final ACP agent message becomes one `message` item. A `memory_used` item and local use-count increments commit with the reply for visible active memories supplied or recalled during the turn. The counts measure delivery to the model. Measured usage from `usage_update` goes to `crew_turns.usage`; absent values stay null.
5. Chains: an agent wakes another only through `handoff` / `ask_agent`. Max 4 agent turns per owner message (`chain_depth`), A→B→A refused; then a `notice` item "Stopped after 4 turns" and the UI offers Continue. Stop cancels the running turn, the queue and pending handoffs of the thread.
6. Daily cap: `budget_replies` turns per agent per day; over it, the turn is not started and a `notice` item says so.

## Crew MCP catalog (separate ingress; crew tokens are refused on the ordinary catalog and code mode)

| Tool | Effect |
|---|---|
| `recall(query, scope?)` | FTS5 search over room-visible active memories; returns id, text, scope, source |
| `remember(text, kind, scope, replaces?)` | a verbatim owner fact in this turn’s standalone `Remember: …` instruction saves with Undo. Owner scope requires an explicit `Remember everywhere: …` (or `Remember for all agents: …`). Other inputs create proposals. Writes a `memory` item |
| `forget(id, reason)` | creates a `forget_requested` item and leaves the memory active for owner review |
| `ask_owner(question, options?)` | `question` item; the turn ends; the answer starts a new turn |
| `handoff(to, objective, done_when)` | `handoff` item; the target answers next |
| `ask_agent(to, question)` | one bounded answer back to the caller |
| `start_build(project_key, machine?, objective, done_when, verify?)` | `builds=never`: refused; `ask`: `build_request` item (Start / Not now); `auto`: start now. The build gets only the brief, no persona or memory. Result returns as a `build` item and wakes the requesting agent once |

Gitleaks and exact matches against stored Vault, Git and provider credentials reject secret-bearing memory writes. The scanner can miss unknown formats. Forget removes the value and quote from the API and from future prompt and recall selection. Historical rows retain the sentence internally for suppression. Restore applies to superseded versions. A forgotten value can return through a fresh owner save.

Room privacy: in a thread with more than one member, prompts and `recall` see only owner-scope facts marked for all agents, the thread's facts and the project's facts; never another agent's private facts.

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
PATCH /api/crew/memories/{id}    {op: approve|dismiss|edit|pin|unpin|forget|restore, text?, rev?}
GET/POST /api/crew/wakes, PATCH/DELETE /api/crew/wakes/{id}, POST /api/crew/wakes/{id}/run
```

The memory API returns RFC 3339 timestamps. PATCH checks `rev` when present. `edit` makes a new stated version. `forget` confirms an agent request, and `dismiss` on an active memory clears the request while keeping the memory active. `dismiss` on a proposal removes it from review.

`/api/events` `state` events name the changed tables; the UI refetches crew queries for `crew_*`. Older peers answer 404: the UI shows Needs update and hides Agents.

## Diagnostics

Every handler, loop and turn records failures through `internal/obs` with ids, kinds, counts and timings only: never prompts, replies, memory text, quotes or tool payloads.
