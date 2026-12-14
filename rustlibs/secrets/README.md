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
Keep it in a dedicated local file owned by the account running the gateway, in
an owner-only directory with mode 0600 for the file on Unix and an owner-only
ACL on Windows. The file contains exactly 32 raw bytes. Install it separately
on each node through an authenticated secret delivery channel and keep a
protected backup outside the mesh. Keep key bytes out of state, replication,
logs, arguments, and environment variables. Reject absent, inaccessible, or
mismatched keys for sealed rows and preserve those rows for retry. The key ID
can be compared during staging without exposing key bytes. The codec accepts
one key at a time. Rotation requires retaining the old key for reads until all
of its ciphertext has been replaced and older replication entries are gone.

Encrypted writes require the Phase 2 typed storage operations and a read path
on every enrolled peer, including the Go rollback build. Keep the existing
legacy path active until these prerequisites are verified. Preserve credential
revision conflict semantics and keep decryption at the credential-use boundary
when wiring storage into gateway callers. This branch provides the codec and
ABI interoperability checks. Key delivery, startup loading, peer readiness,
credential CRUD wiring, and live mesh verification are integration work.
