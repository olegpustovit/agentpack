# UI state registry

Owner requirement. Every feature and screen in the gateway UI may show only the states listed here. The rules are in [AGENTS.md](../AGENTS.md) ("UI state model"). To add a visible state, label, banner or indicator, add it here in the same change. Anything on screen that is not listed is a bug.

The **Remove** column lists what the UI shows today and must stop showing. Delete each entry once its feature matches. This file is done when every Remove cell is empty.

## The seven states

| State | What the person sees | Component | Input |
|---|---|---|---|
| **Ready** | The content. No indicator. | none | enabled |
| **Pending** | The result of their gesture, already in place, with the pending mark (dimmed, small glyph). No label change on the button. | kit `Pending` | enabled |
| **Working** | One line in a fixed place: spinner, the current step, elapsed time. The step text changes and the line does not move. | kit `Working` (`data-slot="thread-working"`) | enabled; new input queues |
| **Loading** | A skeleton where the first data will appear, faded in after 300 ms. Only before the first data. A refetch shows nothing. | kit `RowSkeleton` / pane skeleton | enabled where it can queue |
| **Needs you** | One card in the flow, naming one action: answer, approve, sign in, type `trust`. | kit card (request cards) | enabled; input queues behind it |
| **Failed** | At the item that failed: what failed, Retry and the trace ID. The person's input is kept. Out of sight: `Hud` with Retry and Copy trace (alert model). | inline error / `hud.error(message, retry, error)` | enabled |
| **Unavailable** | A static status: Read-only, Offline, Needs update. | `StatusGlyph` + `Banner` | the only state that disables input |

Implementation states (worker starting, ACP handshake, resume, adapter download, clone, worktree, install, sign-in sync, reconnect, provisional claim) are never states. They map to Pending or Working and may only appear as Working's step text.

## Shell and connection

| Feature | Allowed | Remove |
|---|---|---|
| App boot (`__root`) | Loading (shell skeleton), Unavailable ("Couldn’t reach the gateway" + Retry, with a 10 s deadline) | |
| Live events (Galley frame) | Ready, Unavailable ("live updates paused · retry" after 10 s disconnected, with live controls still usable) | |
| Machine discovery | Loading (rows in System → Machines), Ready, Failed with Retry | |
| Command palette | Ready, Pending (chosen action runs; palette closes at once), Needs you (confirmation replaces the palette), Failed with Hud Retry | |
| View switch (Agents / Build, Crew, System sections, ⌘1–3) | Ready at once, Loading in place before the first data | |

## Sign-in and claim

| Feature | Allowed | Remove |
|---|---|---|
| Login / claim (`auth/login-view`) | Loading (first gateway status), Ready, Pending (form marked with the same button label), Failed (inline under field with Retry and trace), Needs you (“Waiting for approval” in System → Machines), Working (“Waiting for accounts” from a peer) | |
| Recovery (`auth/recovery`) | Ready, Pending (Retry), Failed with trace | |

## Sessions

| Feature | Allowed | Remove |
|---|---|---|
| Build list and families | Loading (first load), Ready, Failed with Retry and trace | |
| Chat and terminal row | Ready with the Galley title and activity time, Pending on an optimistic result, Working, Needs you, Unavailable (Offline or Read-only); terminals can say Exited | |
| Row actions (close, reopen, rename, move) | Pending (row already moved, renamed or gone), Ready, Failed with rollback and Hud Retry | |
| Find and older chats | Ready with local results and history matches in one column, Loading for the first page or next page of older matches, Failed with Retry and trace | |
| Pending changes | Ready, Unavailable (Offline), Needs you (review changed draft), Loading (first review), Pending (discard or apply), Working (restore or install), Failed with Retry and trace | |

## Chat

`chatLifecycle()` derives availability and lifecycle from the session row. The transcript and local intents drive the states shown within the chat.

| Feature | Allowed | Remove |
|---|---|---|
| Open an existing chat | Loading in the transcript with the composer available. Ready with the loaded transcript, or Failed with Retry and trace. | |
| Composer | Ready in every editable chat. Enter sends text and attachments, including while startup or upload runs. Unavailable for archived or offline history and peers that need an update. | |
| Your message | Pending in the transcript until recorded. Unconfirmed sends survive reload and reuse their ID. Ready when recorded, or Failed with Retry and trace. | |
| Message while the agent works | Enters the current turn when the agent accepts steering. Other agents queue it. ⌘↵ interrupts to send. | |
| Agent turn | Working in the transcript, with the current step and elapsed time. Startup, sign-in sync, workspace preparation, compaction, tool use, and scheduled retry are Working steps. | |
| Queued messages | Pending chips above the composer. Edits and removal apply immediately with rollback and Failed with Retry. Send-now marks the chosen chip at once. | |
| Permission / question | Needs you card. The chosen answer appears as Pending in the same card. Failed restores the input with Retry and trace. | |
| Agent sign-in in a chat | Needs you card in the transcript. The gateway resumes chats waiting on that sign-in and delivers queued messages. | |
| Stop turn | Pending ends Working and removes the header's Stop action immediately. Send remains available. | |
| Attachments | Pending on `AttachmentRow` during upload. Failed on the row with Retry and trace. Sending moves the attachment to the Pending message while the upload completes. | |
| Goal | Ready, Pending in the goal pill, Needs you when blocked on sign-in, Failed with Retry and trace. | |
| Model / effort / mode (`chat-config`) | Pending: new value selected at once. Failed rolls back with Retry and trace. | |
| Subagents | Working (same component, nested), Ready, Failed | |
| Git (commit, push, review) | Loading in inspector rows under Load Git details. Pending on the selected action or submitted review comments. Failed with Retry and trace. | |
| Fork, switch to terminal, move | Pending opens the destination at once. Moving is a Working step and sends wait for the handoff. | |
| Not saving history | Failed banner ("Not saving chat history · retrying"). | |
| Saved history | Archived and offline chats are Unavailable. A closed chat offers Reopen and also reopens on send. | |

## Agents / Crew / Threads

| Feature | Allowed | Remove |
|---|---|---|
| Agents and Crew navigation, thread list | Loading (first list), Ready (navigate at once), Failed with Retry and trace, Unavailable (Crew routes absent on older gateways) | |
| Crew list, agent page, builder | Loading (first record), Ready, Pending (saved profile appears immediately or deleted agent leaves the list), Failed with rollback and Hud Retry | |
| Agent triggers | Loading (first list), Ready, Pending (On / Off updates immediately), Working (Running trigger), Needs you (paused after repeated failures), Failed with Retry | |
| Memory and Context | Loading (first records or receipt), Ready, Needs you (memory proposal), Pending (changes apply immediately), Failed with Retry | |
| New thread and thread composer | Ready (draft and addressees editable), Pending (first or subsequent message appears immediately and uses the same ID on replay), Working (Starting thread or agent reply), Failed (retained message with Retry and trace), Unavailable (Read-only) | |
| Thread history and actions | Loading (first transcript or earlier rows), Ready, Pending (stop ends Working immediately, delete removes the thread, Continue continues a capped handoff), Needs you (question or build approval), Failed with Retry | |

## Terminal

| Feature | Allowed | Remove |
|---|---|---|
| Terminal pane / panel / child shell | Loading (screen), Pending (new shell tab), Ready (keystrokes buffer on the client until the PTY attaches), Failed with Retry, Exited, Unavailable | Socket upgrade and PTY errors need a trace ID. |

## New session

Galley uses the New chat pane. Submit opens the new chat at once with its first send and dismisses the form.

| Feature | Allowed | Remove |
|---|---|---|
| New chat submit | Pending with the first message and attachment names in the chat. Workspace and startup are Working in the chat. Failed with Retry and trace in the thread or Activity. | |
| In / on / with pickers | Loading (first project list), Ready, Failed with Retry and trace, Unavailable per machine (Offline, Needs update) | |
| Folder browser, create folder | Loading (first load), Ready, Pending (folder already selected), Failed inline with Retry and trace | |
| GitHub repo and branch | Ready to send while the checkout details load. Failed details offer Retry and trace. Cloning is Working in the chat. | |
| Past conversations | Loading (list), Ready, Failed with Retry and trace. A selected conversation can receive a message on open. | |
| Agent not signed in | Ready to send. Sign-in is Needs you in the chat. | |
| Project details | Loading rows, Ready, Failed with Retry and trace | |

## Project page

| Feature | Allowed | Remove |
|---|---|---|
| Catalog search | Loading (rows), Ready, Failed with Retry and trace | |
| Install / remove package | Pending (package appears or goes away at once), Working for the apply job, Failed with rollback and Retry | |
| MCP sign-in | Needs you (the provider sign-in card), Pending, Failed with Retry and trace | |
| Command settings | Loading, Ready, Pending (changes appear immediately), Failed with Retry and trace | |
| Chats section | Loading (first session list), Ready with project chats in place, Failed with Retry and trace | |
| Folders and project pack | Ready, Pending on checkout removals and pack changes, Needs you on confirmation or revision choice, Loading on pack details, Failed with Retry and trace | |

## System and settings

| Feature | Allowed | Remove |
|---|---|---|
| Agents sign-in (`agents/sign-in`, Vault agents) | Loading (first sign-in methods or shared sign-ins), Needs you (expired CLI sign-in in Usage, link, code, paste field), Pending (chosen method, Continue, or sign out), Failed with Retry, Unavailable (Needs update) | |
| Vault: secrets, MCP connections | Loading (first records), Ready, Pending (new entry or change shown in place), Needs you (OAuth), Working (“Checking sign-in” after OAuth returns), Failed with Retry and trace | |
| Git identities | Loading (first records, profile, machine scan), Ready, Pending (new identity or change shown in the Vault), Failed with Retry, Needs you (GitHub sign-in), Unavailable (Needs update, offline machine) | |
| Notifications / push | Loading (first browser subscription), Ready (device switch and event preferences), Pending (switch immediately reflects choice), Failed (Hud Retry), Unavailable (browser blocks push) | |
| Public access | Working ("Checking HTTPS"), Ready, Pending (turning access off), Failed, Unavailable (owner or environment manages access) | |
| Account | Ready, Pending (Sign out or Sign out everywhere marked in the same row), Failed (Hud Retry) | |
| New chats and Tailscale | Loading (first settings), Ready, Pending (new value appears immediately), Failed with Retry, Unavailable (Needs update or managed by the owner) | |
| OMP pane | Loading, Ready, Pending (override or reset), Failed, Unavailable | |
| Diagnostics | Loading (Problems count and first list or detail), Ready, Pending (issue status), Failed with Retry, Unavailable (Needs update) | |
| Usage | Loading (range data and rows for machines still reporting), Ready (range control, output tokens by CLI and top projects), Failed with Retry and trace, Unavailable (Needs update; offline machine coverage) | |
| Limits | Loading, Ready (CLI rows in Usage), Failed with Retry and trace | |
| Topology | Loading, Ready (System → Machines), Pending (peer actions), Working (per-machine update), Needs you (approve a peer), Failed with Retry, Offline, Needs update | |
| Machine detail | Loading, Ready, Pending (check CLIs, sign out, sync, remove or stop), Working (Downloading, Restarting, Reconnecting), Failed with Retry, Offline, Needs update | |
| Worktrees cleanup | Loading (first list or settings), Ready, Pending (cleaned or removed worktree gone at once, folder and cleanup preferences updated in place), Failed with rollback and Retry, Offline, Needs update | |
