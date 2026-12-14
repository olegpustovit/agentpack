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

Encrypted writes require the Phase 2 typed storage operations and a read path
on every enrolled peer, including the Go rollback build. Keep the existing
legacy path active until these prerequisites are verified. Preserve credential
revision conflict semantics and keep decryption at the credential-use boundary
when wiring storage into gateway callers. This branch provides the codec and
ABI interoperability checks, key-file loading and a peer preflight check.
Key delivery, startup and peer wiring, credential CRUD and live mesh
verification remain integration work.

## State and peer integration

- The typed store needs scoped get, conditional put, delete and metadata-only
  list. A get returns the explicit payload format, opaque bytes, canonical table,
  scope, row key and immutable seal revision. A conditional put takes the same
  identity, explicit format, opaque bytes, clear conflict metadata and the
  expected current row version. Make the payload, format and revision one
  replication unit and return a conflict on a stale write so callers can reread
  and reseal. Legacy rows keep their existing interpretation. Once a row uses
  the sealed format, use Go to open or seal it during a native-library rollback.
- Keep agent rev and sign-out, Git generation, and MCP generation available to
  the DB for conflict resolution. Preserve the MCP same-generation status update
  and use a separate seal revision if the conflict generation is unchanged.
  Include MCP OAuth client secrets in the sealed material along with tokens,
  headers and environment values. Leave names and other listing metadata clear.
  Use a stable mesh-wide scope for shared agent sign-ins, which lack an account
  column. Use the existing account ID for MCP and Git rows.
- Add optional vault_secrets to the verified mesh-only /peer response alongside
  schema_version. Its fields are version (currently 1) and key_id (the lowercase
  hex envelope key ID). Omit it until storage and the key are usable. Preflight
  compares the local capability against a fresh identity-verified response from
  every enrolled mesh peer, including offline peers as missing responses. Use
  the full enrolled set from the registry, not the discovery online set. Fence
  enrollment and writes against the same authoritative membership snapshot.
  Once sealed rows exist, require this capability before serving their snapshot
  or change log to newly enrolled peers. Keep raw key bytes out of the handshake.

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
