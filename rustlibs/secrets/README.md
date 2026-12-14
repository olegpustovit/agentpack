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

## Production activation blocker

Each gateway stores its own registry_peers enrollment. Discovery, first contact,
and owner enrollment can pair a peer on one gateway without changing the lists
on other gateways. CLI join also updates that local table directly. The state
writer has no mesh-wide membership epoch or lease to hold across an OAuth
rotation. A fresh probe and even a locked local snapshot cannot see or exclude a
remote pairing. Checking after refresh is too late because the provider may
have revoked the saved token.

Activation requires an authoritative membership fence shared by enrollment,
sealed writers, and replication serving. A rotating refresh must acquire it
before the provider request and hold it through the credential commit.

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
