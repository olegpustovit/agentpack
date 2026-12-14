# Replicated Vault record staging

The Go host can seal and open version 1 records through either the Rust ABI or
its Go codec. The database must explicitly tag the representation, so callers
can dispatch existing legacy rows to the legacy reader without inspecting the
payload. The sealed representation is one version byte, a 16-byte key ID
(the first 16 bytes of SHA-256 of the key), a random 24-byte nonce, the
ciphertext, and a 16-byte authentication tag. The header, credential table,
account, canonical primary key, and immutable credential revision are
authenticated. The database must preserve those values with the blob when it
relays a revision. Deletion and metadata listing operate on database metadata
and tombstones without opening the payload.

For staging, provision the same independently generated, uniformly random
32-byte key on every enrolled gateway before encrypted writes are enabled.
Install it at vault-keys/mesh.key beneath the trusted local agentpack home.
The gateway account must own the directory and file. Unix requires modes
0700 and 0600 respectively. macOS also rejects extended ACLs. Windows requires
an owner-only ACL on both. The file contains exactly 32 raw bytes. The loader
checks existing files and makes no filesystem changes. Install it separately
on each node through an authenticated secret delivery channel and keep a
protected backup outside the mesh. Keep key bytes out of state, replication,
logs, arguments, and environment variables. Reject absent, inaccessible, or
mismatched keys for sealed rows and preserve those rows for retry. The key ID
can be compared during staging without exposing key bytes. The codec accepts
one key at a time. Rotation requires retaining the old key for reads until all
of its ciphertext has been replaced and older replication entries are gone.

## MCP storage and peer integration

The gateway reads both legacy MCP rows and sealed MCP rows. A sealed row has
an empty client column and a single state JSON cell containing seal_format,
seal_revision, generation, public listing metadata, and the ciphertext. The
ciphertext holds the OAuth client and full credential state, including client
secrets, tokens, header values, and environment values. The renewed state cell
replicates atomically with the existing generation conflict policy. Same-generation
status updates advance seal_revision and authenticate it with the account and
row ID. The metadata list needs no key and projects only names, status, expiry,
issuer and the existing credential metadata and approvals from SQLite.

Existing legacy rows continue to use their existing format, including on
replacement. Only newly created credentials can start sealed. This avoids
introducing a sealed row under a primary key with an older plaintext client
field in the replication log. A sealed row cannot be updated through the
legacy writer. The gateway's Go codec reads sealed rows without the native
library. A pre-feature gateway cannot participate in sealed storage.

## Agent sign-in storage

Agent sign-ins use the existing renewed agent_credentials.value cell. A sealed
cell retains the clear sign-in revision, publisher, timestamp, sign-in state,
and provider expiry for listing. The authenticated payload binds the sign-in
to the mesh scope, canonical harness/file key, and immutable seal revision.
Sealed reads work through Go rollback. Metadata listing opens neither the key
nor sealed payload. Sign-out writes a newer authenticated empty sign-in, leaving
other nodes' local files in place and requiring explicit sign-in to share again.
Provider refresh and logout on a sealed row require the write fence before the
provider call. Existing legacy rows keep their representation.

## Git identity storage

A sealed Git identity retains the existing renewed git_identities.secret cell.
Its clear generation still decides replication conflicts. Its separate seal
revision authenticates the payload with the owning account and identity ID.
SSH private keys and GitHub tokens are inside the envelope. Git author and
selection settings, SSH public keys, and GitHub connection metadata remain
available without the key. Secret edits, key uploads, and imports can use the
same write fence as MCP and agent sign-ins. Updating a sealed Git identity
requires that fence, including during Go rollback. Existing legacy Git
identities keep their representation, and deleting an identity uses the
existing tombstone and binding cleanup.

## Staged mesh readiness

Set AGENTPACK_STAGE_VAULT_READINESS=1 in the gateway process to advertise its
sealed reader after loading the local key. The verified tailnet /peer response
adds optional vault_secrets with version (currently 1) and key_id (the lowercase
hex envelope key ID), plus reader_revision (currently 3 for all three Vault
readers and guarded history serving). MCP-only peers omit reader_revision.
Revision-2 peers can read all three record types but serve without the history
guard. Readiness requires revision 3 even when the envelope and key ID match.
The setting affects advertisement and readiness. Go rollback reads use the
same local key file regardless of this setting.

The owner-only GET /api/library/replication/vault-readiness check probes every
locally enrolled mesh peer afresh and requires a matching identity, replication
schema, reader revision, envelope version, and key ID. Offline, disallowed, and older peers count
as missing responses. Registry-only peers are outside the mesh snapshot. The
endpoint reports reader readiness and always reports sealed_writes_enabled as
false. Raw key bytes stay in the local gateway.

## Local enrollment before activation

Each gateway owns its own registry_peers table. These entry points share the
registry enrollment boundary and retain their existing trust decisions.

| Entry point | Local effect |
| --- | --- |
| Tailnet discovery | Pairs an allowed, identity-verified peer. A peer reporting accounts can start a join on an unclaimed gateway. |
| First authenticated peer request | Pairs the verified caller without starting an account join. |
| Machines Add | Allows the owner to restore an allowed peer. On an unclaimed gateway, this can start an account join. |
| Machines Remove | Records a local tombstone, including for a peer that has never been paired. An automatic pair cannot clear it. |
| Confirmed CLI account join | Approves the specified source and closes the claim window together. The same pending join is retryable. An existing account or a different pending join rejects the operation. |

Enrollment and any change to the claim window commit in one transaction.
Automatic pairing checks the removal tombstone in the enrollment statement.
Registry-only approvals do not grant mesh enrollment. Tailnet sharing policy
still determines which machine identities may use mesh routes.

## Production activation blocker

A transaction on one gateway has no authority over peers enrolled elsewhere.
The partition test demonstrates that A's readiness can pass while reachable B
pairs with C, which A cannot see. Existing replicated Main-epoch gossip and
fresh capability probes alone cannot serialize those operations.

The production fence needs these guarantees.

1. A durable membership authority orders changes from discovery, first contact,
   owner add and remove, CLI join, and any change in identity or admission policy
   that opens an unqualified relay path. An enrolled node needs a verifiable
   enrollment epoch for writes and sealed serving. A node without authority
   during a partition cannot admit peers into the active Vault membership or
   start a sealed rotation. An incompatible or removed peer cannot receive
   sealed history through another node. An older binary that bypasses these
   rules must be refused admission. Go storage and codec fallback in a gateway
   that enforces the rules remain available.
2. Before a provider call that can invalidate a credential, durably reserve the
   operation against its credential identity, expected generation, and qualified
   membership epoch. Hold the reservation through the credential commit. A
   delayed writer, another renewer, or an incompatible membership change
   cannot commit through that reservation. Authority restart or failover must
   preserve unresolved reservations and reject stale fencing tokens. Proving
   the writer lost its lease does not prove the provider skipped its request.
3. A lost provider response or a crash after a successful response and before
   commit is an unknown outcome. Record it durably and block competing or
   automatic retries against that generation. Reconcile only through a
   provider-supported operation identity or recovery API, or require a new
   login that explicitly supersedes the generation. Resolve OAuth client
   authentication style before starting a rotating request. The current OAuth
   auto-detection path can resend a consumed refresh token after a lost response
   and get invalid_grant. The failure test demonstrates this with a fake provider.
4. Qualify activation with fake nodes that partition during enrollment and
   rotation, restart between reservation and provider dispatch, and lose the
   provider response or crash before commit. Verify that only one operation
   can publish, a delayed writer cannot publish after authority replacement,
   and a newly admitted, removed, or downgraded peer cannot read sealed history
   through a relay. Repeat with the Go backend and with a restored local store.

The log server checks the exact page or oversized batch snapshot for sealed
records, including retained changes for deleted credentials and relayed origins.
Before serving them, it probes the enrolled requester's verified tailnet identity
for a matching reader revision, replication schema, envelope version, and key ID.
Oversized chunks repeat this check. The log endpoint accepts direct mesh
requests only, so a gateway cannot lend its reader capability through generic
node forwarding. A refusal returns a conflict without changes,
a transfer descriptor, or an advancing cursor. Legacy-only pages require no
Vault capability. The serving guard is active independently of staging. Sealed
production writes remain disabled until the membership fence exists.

## Staged MCP rotation reservation

The state package exposes this primitive to tests and future activation code.
Only an explicit PrepareMCPRotations call creates its local table. Ordinary
startup and existing refresh paths never call it. Schema and mesh wire versions
stay unchanged. Reservation rows contain a credential ID, operation ID,
expected generation, membership epoch, and dispatch bit. They contain no token,
provider response, or key bytes and stay outside capture and relay.

1. Under a durable authority reservation, authenticate the current credential,
   resolve the provider authentication style, and reserve its exact generation
   locally. Another connection to the same database cannot reserve the same row.
2. Before sending the provider request, commit the dispatch transition. A crash
   before that transition permits compare-and-cancel. After the transition,
   assume an unknown outcome even if the request might never have left the
   process. Reopening the database or observing a newer epoch does not make the
   operation safe to send again. No timeout or lease expiry clears this record.
3. An authenticated response or verified recovery of that operation may publish
   its next sealed generation. The repository checks the original generation,
   operation ID, and epoch, then commits the sealed row and removes the journal
   entry together. An unsuccessful write leaves the reservation intact. If the
   commit acknowledgment is lost, inspect the row and journal before asking
   the authority to reconcile. Never reissue the provider request because a
   local commit returned an ambiguous error.
4. If the provider cannot recover the result, the authority must quiesce the
   prior operation and obtain a newly authenticated login that supersedes it.
   SupersedeMCPRotation publishes that login at the next generation and clears
   the dispatched reservation in the same transaction. The state API trusts
   these recovery proofs from its caller. The local database cannot supply them.

The epoch is a recorded value supplied by the authority. The local table
serializes operations using the same database. A separate node can still admit
peers or reach a provider during a partition. Restoration of an older database
can also discard local reservations. Future activation must fence those paths
and old binaries outside this primitive before allowing provider dispatch.

## Staged fixed authority

The staged authority uses an independent SQLite database on a fixed machine.
Its HTTPS protocol requires a verified machine certificate and pins the
server public key as well as the authority ID. Browser sessions and a member
certificate from another machine on the same account confer no authority.
The authority operator installs a roster from verified reader evidence. Members
cannot edit that roster over the protocol.

The database stores at most one unresolved operation at a time. A roster
change and every staged enrollment or removal use the same ordering as
credential publication and MCP rotation. A grant binds the machine identity,
operation ID, subject, expected generation, and membership epoch. A successful
membership change advances the epoch. Finished rotation receipts prevent
another machine from rotating the same credential generation with a fresh
operation ID while its local replica is behind. Completed operation IDs remain
closed across restart.

The staging binding persists on each member before it resumes serving. First
contact, discovery, owner Add and Remove, and CLI account join all go through
the registry boundary. A separately reopened registry that lacks the pinned
client cannot mutate membership. A staged source also requires the verified
recipient to advertise the same authority binding and consults the authority
before serving a sealed page or chunk. Legacy-only pages keep their existing
route and log behavior. Removing a machine from the authority roster blocks
sealed serving through other staged relays, even while their local peer rows
still exist.

Before a staged MCP rotation, the gateway records the authority operation ID
in the local journal and commits both dispatch transitions. It checks the
authority again after the provider result and before committing the next
sealed generation. A partition before dispatch prevents the provider call.
A partition after the provider call and before publication authorization
leaves the operation for reconciliation. The authority keeps the grant unresolved and denies other
rotations and membership changes across restart. Neither a timeout nor a
restart retries an ambiguous provider request. The operator must reconcile the
provider and local journal before finishing the authority grant. A failed
membership write with an uncertain commit likewise leaves its grant unresolved.

No startup code provisions or attaches this authority. Its tests use fake
machine certificates and OAuth providers. The staged path refuses provider
operations outside the qualified MCP refresh path, including legacy refresh,
interactive login and revocation. Production activation still needs a
provisioning and recovery procedure that quiesces older binaries and external
provider writers before admission. Backend rollback within the fence-aware
binary keeps the SQLite journals. A stale snapshot of the authority database or
a second authority using the same private key can invalidate its guarantees.
The fixed authority therefore has no automatic failover or restore from an
older snapshot. Separate stage tables leave the schema and replicated wire
versions unchanged.

## RustCrypto dependency exception

ap_gate allows exactly chacha20poly1305 0.11.0 with default features disabled
and zeroize enabled, solely in the ordinary ap_secrets dependency table. The
exception removes the custom AEAD implementation. On the i9-12900K WSL2 x86-64
reference host with Rust 1.99.1 and the checked-in dev profile, the median of
five clean, offline debug builds was 0.23 s before and 1.81 s after (+1.58 s).
The exception ceiling is +2.00 s median clean-build cost on that host and can
only decrease. Median cached check was 0.01 s before and 0.02 s after. The debug
library was 440,032 bytes before and 497,728 bytes after.

To reproduce, build parent of 83dccbc9 and 83dccbc9 with cargo build --locked
--offline -p ap_secrets in five fresh target dirs per revision. Prime cargo
check --locked --offline -p ap_secrets and time its next invocation in each
freshly built target. Time ABI op 1 plus free on a 1 KiB fake buffer through
ctypes with five groups of 30,000 calls after one warm-up, advancing the nonce
each call and reading the library allocation counter before and after the
run. This measured 7.82 µs before and 9.34 µs after per seal/free, with zero
warm Rust allocations in both builds. The Rust ABI test checks wire parity
and warm allocation behavior independently of the timing harness.
