# UI state registry

[AGENTS.md](../AGENTS.md) defines when to show these states.

| State | Surface and visible labels |
|---|---|
| **Ready** | Content and controls. A crew thread header names its coding agent: “Auto · Codex” or the forced harness, with Auto and the signed-in harnesses to pick; a saved skill is one quiet row, “Pip learned skill deploy”; the turn receipt adds the choice reason (“62% left”); an agent page links Packages to its folder's project page. Background refresh is silent. Context actions show the item’s existing commands, plus Copy row, Copy path, Copy code, Copy link and Copy line. Vault GitHub identities show the account, scopes when available, and whether the login is shared or disconnected. |
| **Pending** | Kit Pending marks the result in place. Keep the action label. Messages and attachments appear in the transcript or queue; a sent message looks final at once, never dimmed. Rows, tabs, switches and selections already reflect the gesture. |
| **Working** | Kit Working shows one fixed line with spinner, current step and elapsed time. Steps include Thinking, tool use, scheduled retry, Starting thread, Running trigger, Waiting for accounts, Checking sign-in, Checking HTTPS, Downloading, Restarting and Reconnecting. Other controls keep their normal labels. |
| **Loading** | Kit RowSkeleton fades in after 300 ms where first data will appear. Earlier history pages can use a skeleton in their own rows. |
| **Needs you** | A card with one action, such as answer, approve, sign in, type trust, review a draft, choose a Git checkout to create a worktree, or confirm removal. Git shows “Connect a GitHub account with access to … in Vault” when an agent needs a saved login. |
| **Failed** | A thread's coding agent change that failed shows “Couldn't change coding agent” in Hud with Retry (“Needs update” on a gateway without the field). At the affected item, show what failed, Retry and the trace. Offscreen, use Hud with Retry and Copy trace. Chat storage failures show “Not saving chat history”. A crew turn that failed shows “… couldn't reply. Send again to retry.” under the thread. Terminal and socket failures carry a trace when available. |
| **Unavailable** | Read-only, Offline, Needs update or Exited. A missing route on an older peer reads Needs update. A crew thread write to a machine that is down reads “This thread's machine is offline”. Gateway boot shows “Couldn’t reach the gateway” and Retry after 10 s. A live-events disconnect shows “live updates paused” after 10 s, with Retry and controls still available. |
