# State migrations

Migrations are contiguous, additive SQL files. Replicated tables may only gain
columns with defaults; local authentication and synchronization cursors never
become replicated tables.

Use plain `ALTER TABLE` for additive changes and define the replication policy
in the migration SQL. Local tables stay outside the capture policy. Install
capture triggers in the same schema transaction. Generated columns stay derived.

The Rust DB embeds the numbered migrations and `rustlibs/db/src/bootstrap.sql`.
Keep the bootstrap policy in sync when changing capture, seed policy, or the
Crew full-text indexes. Exercise both bootstrap and upgrade paths.

```sh
cd rustlibs
cargo t -p ap_db
cargo t -p ap-host recorded_fresh_bootstrap recorded_state_upgrade
```

Migration 0059 keeps the materialized rows intact, converts retained archive
keys, reclaims the old replication tables, and seeds the origin log and clocks
in one transaction. Finish deferred archive versions on the previous release before
cutover. The release guard checks that reachable peers have no unread old
wire pages. Offline changes that never reached the active mesh can be lost
during cutover.

acp_session_owners replicates native ACP session ownership (formerly hidden `ownership-*` rows in
sessions); each node reads only its own bindings.

Machine-local account bindings and pending joins live in local_node. Browser
session epochs stay local; mesh_settings retains the shared revocation epoch
even after users are deleted. Do not reset that key when reclaiming an owner.

mesh_settings also holds global packages: `global_package/<email>/<id>` is one item and
`global_scope/<email>/<id>/<target>` one scope, so edits of different targets on two machines merge.

archive_event_clocks replicates conflict positions. Keep each clock in one
JSON cell so a Main handover transfers a complete position. Archive pruning
records the copied clock before deleting a live event. A late edit is journaled
in the same transaction that applies the page and its origin cursor. Main
acknowledges the journal entry only after the archive commits it.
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

Write triggers append batches to the origin log in the same transaction as
materialized updates. Each receiving peer uses the original origin and
sequence to deduplicate relays. Keep local ingestion versions for change
notifications and track origin positions separately. Shared fields use hybrid
logical clock and node ID order. Renewed fields compare revision first. An
owned field requires its recorded owner. A handoff dependency or archive guard
can defer a batch while the cursor advances. Acknowledged tombstones can shed
their field clocks. Retain the compact delete record for peers that join later.

The origin log is trimmed (`gateway/replication/trim.rs`). A row goes only after every
enrolled peer seen in the last 14 days acknowledged it (`sync_peer_seen`, local), and nothing
goes while a seen peer runs another wire schema. Kept: one row per current value, every delete
record, all `node_id` history and archive clocks. A kept event row drops its body and reads it
from `conversation_events` when served, so a new or long-absent machine replays what is left
through the ordinary pages. `sync_trim` is the local cursor per origin. A binary older than
schema 77 must not serve a trimmed log; the schema check stops it opening the database.

`push_keys` and `push_subscriptions` replicate the APNs signing key and device tokens,
including secrets. Main sends to every device. Without Main, each gateway sends
to subscriptions it created. The gateway deletes retired Web Push subscriptions
and VAPID keys through the same replicated tables.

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
from Settings in the app leaves a newer empty row that stops sharing without deleting other
nodes' files.

The gateway advertises the mesh wire version as `schema_version` from
`SCHEMA` in `rustlibs/host/src/gateway/replication/mod.rs`. A local-only
migration leaves it unchanged. Update the version when changing the replicated
schema or protocol. Peers on the old value show Needs update until they upgrade.
