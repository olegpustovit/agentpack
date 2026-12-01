# State migrations

Migrations are contiguous, additive SQL files. Replicated tables may only gain
columns with defaults; local authentication and synchronization cursors never
become replicated tables.

When altering an existing replicated table, start the file with
`-- crsql-alter: <table>`. The migration runner's `alterCRR` helper wraps its SQL
in `crsql_begin_alter` and `crsql_commit_alter`, inside the version transaction.
Use one replicated table per alteration file. Creating a new table uses ordinary
SQL followed by `SELECT crsql_as_crr('<table>')` when it should replicate.

acp_session_owners replicates native ACP session ownership (formerly hidden `ownership-*` rows in
sessions); each node reads only its own bindings.

Machine-local account bindings and pending joins live in local_node. Browser
session epochs stay local; mesh_settings retains the shared revocation epoch
even after users are deleted. Do not reset that key when reclaiming an owner.

archive_event_clocks replicates conflict positions, not chat bodies. Keep each
clock in one JSON cell so a Main handover cannot mix fields from different
positions. Archive pruning records original clocks before tombstones. Sync writes immutable
archive_edits backups in one transaction before applying a page that could absorb
a newer body. The received page and cursor commit together. Main deletes each backup only after its archive commits it. These
independent backups may survive a rejected page and are safe to relay or retry.
conversation_checkpoints is local: the owning worker's fold of a chat's log, written in the same
transaction as the events and the sessions row's derived columns (conversation_state, waiting,
subagents, goal, title). conversation_events.kind is a virtual column derived from body, so it never replicates.
archive_blobs retains required attachment references; archive_cleanup is local. sync_quarantine is also local and records rejected
incoming change versions without copying their values. sync_deferred is local: a peer version the
archive guard refuses (an archive marker for a chat still working here) is stored whole, with every
later version touching the same chats, while the peer cursor moves on; the next page replays it in
arrival order once the guard clears.


mcp_credentials and mcp_credential_approvals replicate MCP logins, secrets
included, on purpose: one login serves every node. Mutable token state stays in
the single `state` JSON cell so a refresh is never mixed with another node's.

Registry public objects, names, heads, tombstones and drafts are replicated.
registry_bindings and registry_peers are local: raw configuration secrets and
machine trust must never enter a change page. Draft bodies store stable target
node IDs; local aliases are applied only at the Store API boundary.

The pinned extension keeps per-author db_version counters. The transport uses a
monotonic database-wide counter instead: applied source-version groups receive
new local transport versions, preserving author, column version, lifetime and
sequence. The local persisted counter advances atomically with data and cursor.
Writer connections are retired between transactions so the next native write
reloads that counter. Never derive the high-water mark from surviving clock rows:
overwriting the last row of an old version must not move a peer's cursor backward.

push_keys and push_subscriptions replicate Web Push VAPID key pairs and browser
endpoints, secrets included, so Main can notify every device. The oldest key pair
(created_at, then public_key) is current; each subscription records the key it was
made with, and its creating node for meshes without a Main.

omp_settings replicates network-wide Oh My Pi settings, one sparse JSON row per changed key.
Each gateway renders the rows into its own `omp/settings.yml` overlay.

agent_defaults replicates the defaults for new ACP chats. An absent key is enabled.
The session's keep_native_subagents, code_mode and replace_shell columns store the policy for the life of the chat.
Its default of zero preserves replacement when agentpack tools are available.

agent_credentials replicates agent sign-in files, secrets included, so signing an
agent in on one node signs it in on all of them. Each publish raises the row's `rev`;
the local `agent_credential_installs` table records what this machine last installed or
published, so a changed local file is published and an unchanged one takes the latest
revision, without comparing clocks across machines. A sign-out
from the web UI leaves a newer empty row that stops sharing without deleting other
nodes' files.

The mesh wire version is `ReplicationVersion`, a hash of the replicated tables'
columns. A local-only migration leaves it unchanged; adding or changing a
replicated column fails `TestReplicationVersionIsPinned` until the constant is
updated, and peers on the old value show Needs update until they upgrade.
