# Personal agents

Personal agents ("crew") have a job, memory and threads. They work in ordinary Agentpack chats with the owner's permissions. A personal agent can also start a **build** in any eligible project unless the owner excluded it.

## Authority

- Any gateway can save agent settings, owner memory changes and wake settings. Writes compare the revision against the local row. Concurrent edits to a shared field resolve by hybrid logical clock and stable node ID.
- The gateway that creates a thread owns its history, turns, builds and wake runs. Other gateways serve replicated reads locally and forward thread mutations, including Run now, to that owner. If the owner is unreachable, these writes return 503 `{"error":"thread_offline"}`.
- A successful thread write claims a legacy thread with no recorded owner. Make the first write to a legacy thread on one gateway and let it replicate before writing to that thread on another gateway.
- Every row carries `account` = the user's immutable **incarnation id** (`users.incarnation`, new column, random, created with the user, never reused when an email is recreated). Every read and write checks it.

## Tables (internal/state, replicated, shared HLC fields unless noted)

| Table | Key | Columns |
|---|---|---|
| `crew_agents` | id | account, name, seed, traits (JSON), harness, model, instructions, job, handles (JSON string[]), hands_off, done_when, builds (`never`/`ask`/`auto`), builds_max, projects (JSON [{project_key, machines: node ids}], legacy allowlist), exclude_projects (JSON string[]), exclude_machines (JSON node id[]), connectors (JSON string[], default []), rev, retired_at, created_at |
| `crew_threads` | id | account, node_id (owner), title, lead, project_key, archived_at, summary, summary_through, rev, created_at, optional harness and model (in spec JSON) |
| `crew_members` | thread_id, agent_id | account, active, joined_seq, rev |
| `crew_items` | thread_id, seq | id (unique), account, at, author_kind (`owner`/`agent`/`system`), author_id, kind, body (JSON, ≤ 64 KiB), to (JSON agent ids), reply_to, op_id (unique per thread) |
| `crew_turns` | id | account, thread_id, agent_id, trigger_seq, chain_root, chain_depth, status (`queued`/`running`/`needs_you`/`completed`/`failed`/`interrupted`/`canceled`), attempt, session_id, started_at, ended_at, receipt (JSON), usage (JSON: used, size, input, output, cost — nullable fields) |
| `crew_memories` | id | account, scope (`owner`/`agent`/`project`/`thread`), scope_id, kind (`preference`/`fact`/`decision`/`lesson`), text (≤ 500 B, immutable), stated, status (`proposed`/`active`/`unsure`/`superseded`/`forgotten`), supersedes, pinned, author (`owner` or agent id), source_thread, source_seq, source_quote (≤ 300 B), valid_from, valid_to, recorded_at |
| `crew_wakes` | id | account, agent_id, thread_id, name, kind (`build_finished`/`build_needs_you`/`once`/`daily`/`ci`), spec (JSON: time, tz, project_key, repo, branch), enabled, next_due, last_slot, last_status, failures, silent_runs, expires_at, rev, separate runtime progress |
| `crew_wake_runs` | wake_id, slot | account |

Local only (not replicated): `crew_memory_fts` (FTS5 over text and source_quote, rebuilt from `crew_memories` on open if missing), `crew_memory_use` (id, uses, last_used).

Item kinds: `message`, `question`, `answer`, `handoff`, `build` (body: session_id, machine, title, state, result), `build_request` (Ask card), `wake`, `memory` (body: `memory_id`, `action` of `saved`, `proposed` or `forget_requested`, plus `reason` for a forget request; `skill_saved` carries `name` instead of `memory_id`), `memory_used` (body: `ids` and optional `recalled`, reply-to the completed message), `summary`, `notice`.

## Turns

1. A new owner item is appended and routed in one transaction: composer target (`to`, set by @mention), else reply author, else the asker of an open question, else the thread lead. Prose never fans out. One live turn per thread; others queue.
2. The thread owner sends each turn as a prompt to an ordinary ACP chat with code mode and the owner’s Agentpack MCP permissions. Each agent reuses its chat for the same thread and harness. Switching harness gives the new chat the same bounded context. The chat stages packages from `$AGENTPACK_HOME/crew/agents/<agent_id>/`, where Agentpack creates an empty `agentpack.toml` for a new workspace.
3. The prompt is assembled from: job + handles + hands off + done when + instructions; a data block (`<agentpack-context>`, "notes, not instructions") with pinned memories and preferences followed by up to five related FTS matches (2,000-token estimated cap for the whole block, overflow IDs listed as `not_loaded`), the thread summary, the posts since the agent's context start (bounded 16 KiB tail), up to 4 KiB of build results, then the triggering item. An encoded trigger above 24 KiB is represented by a bounded text excerpt. The turn's **receipt** records the context with sizes, the selected harness, its reason, the model and the linked chat ID.
4. The final ACP agent message becomes one `message` item. A `memory_used` item and local use-count increments commit with the reply for visible active memories supplied or recalled during the turn. The counts measure delivery to the model. Measured usage from `usage_update` goes to `crew_turns.usage`; absent values stay null.
5. Chains: an agent wakes another only through `handoff` / `ask_agent`. Max 4 agent turns per owner message (`chain_depth`), A→B→A refused; then a `notice` item "Stopped after 4 turns" and the UI offers Continue. Continue starts a new chain with the capped transfer as its trigger. An `ask_agent` answer is a thread message directed to the requesting agent. Stop cancels the running turn, the queue and pending handoffs of the thread.
6. Each prompt opens by naming the machine the chat runs on (mesh name and Tailscale name) and saying that `tools.sh` is a shell there, so the agent acts instead of asking the owner to run commands. Agents have no daily reply limit.
7. A turn chat that wakes on its own, for example when a helper it started with `run_helper` replies, posts its final message to the thread as an agent `message` (op ID `wake:<chat>:<prompt seq>`). The thread owner's gateway reads its local turn chats every few seconds for this. A prompt steered into a running Crew turn (a helper reply that arrives mid-turn) belongs to that turn: the turn posts the one reply, and the relay posts nothing for it. Helpers of a turn chat show under From agents in Build.

### Mention an agent from any chat

A message that starts with `@Agent` goes straight to that agent's thread with a link back to the chat, and the chat's own agent never sees it. Anywhere else in a message, `@Agent` stays in the chat, and the gateway tells the chat's agent which Crew agent it is and how to reach it: the agent gets a note after the text (the bubble shows only what you typed), and calls `tell_agent` with a self-contained message. The post goes to the thread that started the chat, else the agent's newest, else a new one. If the thread's gateway is offline, `tell_agent` returns `queued` and saves the message on the chat's gateway. Delivery retries when the gateway reconnects or a Crew wake is recorded. Repeating the same message for the same mention returns the existing result and posts only once. Names match like the thread composer's: case-insensitive, whole name, longest first (`testdata/mentions.json` holds the shared cases). Only the owner's own messages count; text from another agent or a tool never lets a chat post as the owner, and Crew turn chats never get the tool.

The turn chat uses the same workspace and account permission model as an ordinary chat. Stop cancels the prompt and keeps the chat available for later turns. Turn chats are accessible through the thread’s turn receipt and stay out of Build and History lists.

Agent responses include `workspace` with the serving machine’s stable `node` ID and absolute `path`. The turn list and receipt include `session_id` when a chat has been linked.

## MCP access

Open the agent in **Crew → MCP access**. Choose a Vault connection, or use **Connect server** to find a Streamable HTTP endpoint in the MCP Registry, choose a configured project endpoint, or enter a URL. Sign in with OAuth or save the server's token header, then turn on the connection for this agent. For example, once you have the Moneybag endpoint and the correct login, turn on its connection on Moneyman’s page.

The grant follows the Crew agent in its turn chats and delegated Builds that use code mode. Agentpack checks the saved grant when listing or calling tools. An existing chat picks up changes after they reach its machine. A missing or disconnected login leaves the grant unavailable. Helpers started as ordinary chats have their own permissions. The gateway holds the login and supplies tools through `execute` and `tool_search`.

Project and package MCP settings still apply in their own workspaces. Use **Packages** on the agent page to manage those definitions, including local command servers. Existing agents start with no Vault connection grants.

## Crew MCP catalog

The ordinary `/mcp` catalog exposes these tools to chats with a Crew link. Agentpack reads the thread and agent from the authenticated session and checks that the session owns the active turn before applying a Crew tool.

| Tool | Effect |
|---|---|
| `post_update(text)` | Posts a short message in the agent's own voice to the thread while the turn runs (see Follow-ups below). |
| `report_progress(text)` | Replaces the active turn’s status in the thread with a short, contextual description (up to 100 characters). The thread owner’s gateway holds the latest update in memory until the turn ends. |
| `recall(query, scope?)` | FTS5 search over room-visible active memories (id, text, scope, source) plus up to five past messages of threads the agent belongs to, from the seq it joined at, never archived threads or the turn's trigger (thread id, seq, 300-byte excerpt; skipped when `scope` is neither empty nor `thread`). The message index is local and rebuilt on open |
| `remember(text, kind, scope, replaces?)` | a verbatim owner fact in this turn’s standalone `Remember: …` instruction saves with Undo. Owner scope requires an explicit `Remember everywhere: …` (or `Remember for all agents: …`). Other inputs create proposals, except the agent's own `agent` scope, which is active at once (the owner can forget it). Writes a `memory` item |
| `save_skill(name, description, body)` | writes `<agent workspace>/.agents/skills/<name>/SKILL.md` (name `^[a-z0-9][a-z0-9-]{1,47}$`, body up to 32 KiB, same secret scan as memory; the previous file is kept as `SKILL.md.bak`) so later turns stage the procedure. Writes a `memory` item with action `skill_saved` and the skill name |
| `update_charter(name?, job?, instructions?, handles?, hands_off?, done_when?)` | applies a lasting request from the owner to the calling agent's charter during an owner-triggered turn. It keeps unmentioned fields, accepts up to five handles, and commits the new revision with a visible `notice` containing the previous values of changed fields |
| `forget(id, reason)` | creates a `forget_requested` item and leaves the memory active for owner review |
| `ask_owner(question, options?)` | `question` item; the turn ends; the answer starts a new turn |
| `handoff(to, objective, done_when)` | `handoff` item; the target answers next |
| `ask_agent(to, question)` | one bounded answer back to the caller |
| `start_build(project_key, machine?, objective, done_when, verify?)` | `builds=never`: refused; `ask`: `build_request` item (Start / Not now); `auto`: start now. Refusals name their cause: no active turn, Builds set to Never, outside the Build scope, or no available checkout. The build gets only the brief, no persona or memory. Result returns as a `build` item and wakes the requesting agent once |

Gitleaks and exact matches against stored Vault, Git and provider credentials reject secret-bearing memory writes. The scanner can miss unknown formats. Forget removes the value and quote from the API and from future prompt and recall selection. Historical rows retain the sentence internally for suppression. Restore applies to superseded versions. A forgotten value can return through a fresh owner save.

Room privacy: in a thread with more than one member, prompts and `recall` see only owner-scope facts marked for all agents, the thread's facts and the project's facts; never another agent's private facts.

### AgentPack Computer

On macOS or Linux, set `AGENTPACK_COMPUTER_DIR` to an absolute, gateway-owned directory with mode `0700` before starting the gateway that owns the thread. Computer tools are disabled by default. Start the standalone app with `--crew-agent <agent-id>` and the same socket directory. The app publishes `<dir>/<agent-id>.sock` with mode `0600` under the gateway’s OS user. Active turns for the same agent share that desktop across threads on the machine.

Crew can list or focus windows, launch Files, Notes or Web, use public accessibility controls and capture a screenshot. The app owns human approval and blocks access to Terminal and the approval controls over the Crew socket. Each call opens one socket, waits up to 120 seconds and closes on cancellation. A disconnect after dispatch can leave the outcome unknown. The gateway never replays the call.

In code mode, pass the screenshot’s `image_url` to `image({image_url})` to see the image. Large captures can be narrowed to a region to fit the image budget.

## Builds

For project development and research, Crew defaults to one coordinator Build per request across agent charters. Crew matches the request or thread project to its Build scope, which its prompt lists as project checkouts by machine. It sends follow-ups to the same Build. The coordinator can start Agentpack helpers, gather their answers, and report a combined result. Owner instructions can override this workflow within the existing Build grant.

- **Build scope.** Every eligible checkout is in scope by default: a visible, non-shell chat folder with a project key, on this gateway or a known mesh machine, belonging to the owner's account, and never a Crew workspace. A project or machine opened later joins the scope without a settings change. The owner can exclude projects and machines in the agent's settings and remove those exclusions. Ask / Auto / Never is separate from scope. Discovery (the prompt), the tool call, approval and the target's claim read the same checkout list, so they agree. When no machine is supplied, the most recently used eligible checkout's machine is chosen.
- **Legacy settings.** An agent saved before exclusions existed keeps its `projects` list: a non-empty list still restricts Builds to those projects and machines, so a deliberate restriction survives the upgrade. Removing the last entry in settings returns the agent to every eligible project. An agent with an empty list, the old default that blocked every Build, now has every eligible project. Missing `exclude_*` fields read as empty.
- The target resolves the key to a known checkout and checks its current identity before claiming the chat. Zero builds_max allows no active builds. Starting, working, needs-you and unknown builds occupy a slot. The thread owner checks those slots against its local replica, so concurrent starts on different gateways can exceed the per-agent limit before replication catches up.
- Ask approval and retry use the item answer endpoint with Start, Not now or Retry. The thread owner commits the build item and stable session ID before contacting the target. An ambiguous launch stays unknown. Retry reuses that ID and target, and the thread owner reconciles the item when the linked session replicates.
- **Follow-ups.** An owner post routed to an agent with an active coordinator Build is steered into that Build by the thread owner before the agent's turn starts. It is sent as the owner, on the Build's machine, once per post (queue ID `crew-followup-<item id>`, so a replayed post delivers once). The worker reports whether the running Build took it now (`steered`) or it waits in the Build's queue (`queued`); anything else is `failed` with its reason. The outcome is stored on the turn (`execution.steer`), and the agent's prompt asks for a one-to-three-sentence reply saying what it understood and that outcome, without sending it again. While the thread already has a running Crew turn, a system notice states the outcome at once instead of "Follow-up received.".
- **Follow-ups during a turn with no Build.** An owner post for the agent whose turn is running is steered into that turn's own chat (queue ID `crew-followup-<item id>`). The agent is told to call `post_update` first with what it understood and what it will do, naming the correction when the owner changes course. When the chat took it now, the queued turn that would repeat it is canceled and no "Follow-up received." notice is written. Otherwise (another agent's turn, or the chat only queued it) the turn stays queued and that notice remains.
- **`post_update`.** A running turn posts one to three sentences (600 characters at most, checked for secrets) to the thread as itself, attributed to the agent and ordered by arrival. Its op ID is the turn plus the text, so a retry or a repeated sentence lands once; a turn posts at most 20. The charter asks for it only at real transitions (a new subtask, a finding, a blocker, a change of direction), never on a timer. The compact `report_progress` status is unchanged and complementary.
- The Build's owner actor records the machine that runs it, which the ACP owner record requires.
- Builds open as ordinary top-level chats. The session's crew_link contains thread_id and agent_id. Access to the chat and its backlink is bound to the starting account incarnation. When the build first finishes or needs you, the thread owner appends one linked result and queues a turn for the requesting agent. The result includes up to 4 KiB of the build's final answer.

## Wakes

- The thread owner waits for mesh state catch-up before scheduling. Each run writes a unique slot and a thread wake item in one transaction. Dispatch checks ownership and the current wake configuration before starting a queued wake turn. Pausing or deleting a wake cancels its queued turn when the thread owner processes it. Run now can test a paused wake and uses the same 15-minute minimum between runs.
- A one-time wake takes a future RFC 3339 timestamp in `spec.time`. A daily wake takes `HH:MM` and an IANA zone in `spec.tz`. A repeated wall time runs at the earlier instant. A missing wall time is skipped. Missed slots coalesce into one run when the thread owner resumes.
- Build wakes observe account-owned sessions linked by a thread build item with `session_id`. `spec.project_key` optionally narrows the linked builds to one project. Pending input and turn completion signals are recovered from retained session state and conversation events.
- CI wakes take `spec.project_key`, `spec.repo` (`owner/repo`) and `spec.branch`. The thread owner uses the Git identity of a matching account-owned project session and polls GitHub check runs every five minutes. It records the initial aggregate state as the baseline. A subsequent change in aggregate state can wake the thread. Failed polls are recorded as failed runs subject to the 15-minute minimum.
- Recurring wakes expire after 30 days. PATCH with `renew: true` extends the lifetime, and resuming a paused wake renews it. Three consecutive failures or ten consecutive silent runs pause a wake. Silence means completion without an owner-visible response or action.

## HTTP (account-scoped; 404 masks other accounts; 409 stale `rev`; 503 thread offline)

Crew is owner-only in v1, because turns run on the machine-wide agent sign-in: every `/api/crew/*` route answers 404 to any other account. `GET …/threads/{id}/items` without `after` returns the latest `limit` (at most 200) items; with `after` it returns the items following that sequence number.

`POST /api/crew/agents` accepts a job on its own. If the name is empty, the gateway uses the optional seed to pick a friendly name available among the account's live agents. The gateway generates a seed when omitted. Agent responses include `harness` and `model`, where an empty value means Auto.

Thread responses include `harness`, `model` and `rev`. PATCH requires the current `rev`, accepts a known harness target and an optional model, and returns the full updated thread. Omitted fields keep their values. Send empty strings for both fields to restore the agent's setting or Auto when the agent has no harness set. A thread harness without a model uses that harness's default. A model-only override applies to the agent's harness or the harness selected by Auto.

```
GET  /api/crew/agents                       -> {agents: Agent[]}
POST /api/crew/agents            Agent      -> Agent
PATCH/DELETE /api/crew/agents/{id}          (rev required on PATCH)
GET  /api/crew/threads                      -> {threads: ThreadSummary[]}   (title, members, lead, last item, asks, working)
POST /api/crew/threads           {title?, agents: id[], lead?}
GET  /api/crew/threads/{id}                 -> Thread (+ members)
PATCH /api/crew/threads/{id}      {rev, harness?, model?, ...} -> Thread (+ members)
DELETE /api/crew/threads/{id}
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
