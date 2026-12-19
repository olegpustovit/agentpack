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

## Keychain bridge and handler ownership

Claude's macOS fallback reads the modification attribute of its separate
synced-file Keychain item. The Go adapter owns the service name, attribute-only
lookup and stale-item cleanup. Secrets ABI operation 5 takes only the attribute
output and returns the timestamp digits. Neither the command nor the native
operation requests the item's password. Go validates the calendar time and
keeps the existing strict older-than comparison at second precision. A missing
or invalid modification attribute leaves the item intact.

The stale-item check requires a library with the metadata capability. If the
capability is unavailable, the item stays intact. The operation adds no Keychain
writes or mesh records. Claude's normal
login remains in its harness. Cursor's fake-home Keychain links and Codex or
Antigravity keychain-backed logins remain harness-owned. The bridge does not
copy those Keychain entries into Vault.

| Phase 3 boundary | Current token or payload owner |
| --- | --- |
| MCP OAuth | The Secrets adapter owns pre-registered and dynamic client setup, callback code parsing, both login exchanges, revocation, refresh, legacy conversion eligibility, and OAuth/static delivery projections (ops 13 and 14) for the local bridge, worker, project app, and Code Mode boundaries. Gateway handlers never read token bytes or open full MCP credentials for delivery or metadata lookups (named secret matching, project login validation, and listing stay metadata-only). Legacy rows retain their existing storage format. Package approval and removal use database metadata. |
| Git identities | The Secrets adapter owns the device token, outbound GitHub and Git operations, and generation, import, and local delivery of SSH keys. Rust Secrets masks raw GitHub tokens and their Basic-auth form in diagnostics. Gateway handlers handle public metadata and the existing authorized mesh transfer. |
| Agent sign-ins | The Secrets adapter holds the file and replicated sign-in bytes, applies harness validation and refresh callbacks, and installs the chosen credential. The gateway compares revisions and digests, selects the renewer, and schedules cross-harness lending with opaque loans. OpenCode and OMP receive only the access grants for the providers they support. Grok's local renewal copy runs separately. Browser status and shared-sign-in listings use metadata. |
| Keychain | The Claude bridge exposes modification time only. Other platform login stores and their native prompts remain harness-owned. |
| Other gateway credentials | Code Mode checks connector metadata before dispatch. The Secrets adapter screens Code Mode MCP output against values sent on authorized calls and filters echoed arguments and staged values from errors. Crew retains its account-scoped legacy lookup and generic detector, and Secrets returns only the legacy match decision. The Secrets adapter generates VAPID keys and sends encrypted Web Push notifications using opaque subscription material. The gateway handles consent, endpoint policy, recipient routing, and the public key. Web Push retains its legacy replication format. Gateway and MCP issuer credentials used for inbound authentication form a separate trust boundary. |

ABI 1.1 adds sealed OAuth bridge delivery as operation 13 (capability bit 9).
Rust authenticates the ciphertext against the record AAD, checks the expected
generation, and decodes and formats the Authorization value. Rust wipes the
decrypted record before returning the projection. The ABI result is an access
presence byte followed by seven fields with little-endian 32-bit byte lengths.
It carries the final Authorization value, status, renewer, static headers when
there is no token, environment, and public issued-at and expiry JSON values.
Go interprets the projected times with the existing time decoder and passes
opaque headers to the gateway. The OAuth client secret and refresh token stay
inside the decrypted record.

ABI 1.0 pins, forced Go, and records outside the bounded native JSON reader
use the existing sealed reader. The native reader accepts ordinary OAuth cells
up to 64 KiB with up to 64 levels of nesting. Go handles unusual shapes such
as case-folded and duplicate fields or surrogate escapes. Authentication,
generation and ABI failures stop delivery. Legacy rows still use operation 6
(capability bit 2) or Go to format parsed token fields. Record and gateway
wire formats are unchanged. ABI 1.0 pins continue to advertise their original
capabilities.

GitHub diagnostic redaction uses ABI v1 operation 7 (capability bit 3).
It accepts diagnostic bytes and the raw token. Rust derives the Basic-auth
form, applies the existing two replacements, and returns the redacted bytes.
The adapter discards the diagnostic if an advertised op 7 fails. Installed
pins without op 7 and forced Go use the existing redactor. Git and HTTP
execution still supply the authorized credential from Go. No storage,
transport, or dependency changes are required.

MCP process environment encoding uses ABI v1 operation 8 (capability bit 4).
After bridge or Code Mode authorization, Rust joins each static name and value
into one process environment entry. Installed pins without op 8 and forced Go
use the original concatenation. An advertised operation failure stops the
launch. Legacy record JSON and environment bridge JSON stay in Go. Go still
holds the selected values for wire delivery and Code Mode masking, and exec
receives the encoded environment through Go.

Static MCP header JSON uses ABI v1 operation 9 (capability bit 5) after bridge
authorization. Go passes sorted UTF-8 name/value pairs and Rust emits the same
JSON object as Go, including control and HTML escapes. Non-UTF-8 input, installed
pins without op 9, and forced Go use the existing encoder. An advertised operation
failure fails delivery. Go still decodes stored records, assembles the response,
and supplies plaintext to the HTTP transport and Code Mode redaction. The HTTP
transport retains its existing field validation at dispatch.

Code Mode Vault screening uses ABI v1 operation 10 (capability bit 6). Go passes
candidate catalog, result, or error bytes and the tracked JSON-escaped values
from that connection. Rust returns one match bit. The caller drops matching
output and suppresses output on failure of an advertised operation. The native
operation accepts UTF-8 text, up to 256 literals and 2 MiB of literal bytes. The
product of text length and literal count is capped at 16 MiB. Older pins, forced
Go, non-UTF-8 text, and inputs beyond these bounds retain Go screening. Go keeps
authorization, tracking across credential rotation, and the separate masking of
staged values and echoed arguments. There are no storage or wire changes.

ABI 1.2 adds sealed static MCP delivery as operation 14 (capability bit 10).
Rust authenticates the ciphertext against the record AAD, checks the expected
generation (returning status 5 on mismatch), validates the empty client and
static state fields, and returns four length-prefixed fields: status, updated_at
JSON, headers map, and env map (each map empty for null/absent or 0x01 followed
by framed UTF-8 key/value pairs). Rust wipes the decrypted record before
returning the projection. Records outside the bounded native JSON reader return
status 3 for the compatibility reader, as do older pins and forced Go.

The Secrets source-build release gate requires ops 6 through 15. It checks both the
installed library and forced Go. For an explicit candidate artifact, set
AGENTPACK_TEST_SECRETS_REQUIRE_OP6 through AGENTPACK_TEST_SECRETS_REQUIRE_OP15 to 1
when passing it to scripts/qualify-release-lib.sh. Explicit older ABI v1 pins
can qualify the Go fallbacks without those settings.

Single OAuth removal gives the Secrets Go adapter the exact row selected by
the deletion transaction. The adapter opens an authenticated sealed row via
`libap_secrets`, or via the Go codec during rollback, and prepares an opaque
revocation operation. Legacy rows use the same provider operation. The gateway
dispatches it only after the tombstone and approval removals commit. The Go
adapter owns the plaintext revocation request and uses the gateway's outbound
transport policy. It sends credentials only to the configured endpoint and
rejects redirects. Provider failure leaves the committed deletion in place.
Bulk revocation clears the owning account's OAuth token sets and advances
their generations in one transaction. It retains the connections and package
approvals. Secrets prepares provider calls from the rows in that transaction,
and the gateway dispatches them after commit. A failed provider response leaves
the rows signed out. The staged authority refuses both revocation routes until
they have a provider recovery protocol. Other provider exchanges, authorized
delivery and private key materialization still handle plaintext in Go.

The fenced OAuth refresh prepares an authenticated snapshot with the selected
Secrets codec. The gateway gets scheduling metadata and an opaque operation.
After both dispatch records commit, the Secrets Go adapter performs the token
exchange with the configured authentication style, refuses redirects, and seals
the updated payload. The gateway commits ciphertext only after the authority
permits publication and the stored row still matches the dispatched snapshot.
Even a same-generation change invalidates that snapshot. A lost provider
response or a discarded stale result leaves the dispatch unresolved for
provider reconciliation. A lost finish after a successful commit is still
recoverable with the local receipt. The envelope,
replication policy, and Go codec rollback are the same as for other sealed
MCP writes.

For legacy refresh, Secrets writes the existing JSON format through the
generation-checked persistence callback so older gateways can still read it.
Missing refresh tokens and terminal provider rejections mark the row for
login without advancing past the last known generation. A lost provider
response leaves the row as it was.
The adapter tries another client authentication style only after explicit
`invalid_client` rejection. Legacy storage has no durable dispatch journal,
so a later independent refresh can reuse the last stored refresh token.
Unstaged OAuth login uses the SDK's existing exchange behavior. Secrets
passes a write operation to the gateway and sends the legacy client and
state JSON directly to the repository. Legacy rows still replicate in
plaintext for existing readers.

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
The sealed reader decodes the sign-in from the borrowed ABI v1 operation 4
buffer. Operation 11 (capability bit 7) decodes the unescaped base64 data field
before Rust wipes both native buffers. Go retains the decoded credential for
harness validation and installation. Legacy rows, escaped strings, byte arrays,
and encoded inputs beyond the native bound use Go decoding, as do older pins and
forced Go. An advertised operation failure rejects the sign-in. Metadata listing
opens neither the key
nor sealed payload. Sign-out writes a newer authenticated empty sign-in, leaving
other nodes' local files in place and requiring explicit sign-in to share again.
Provider refresh and logout on a sealed row require the write fence before the
provider call. A staged authority still blocks provider actions without a
recovery protocol. Delivering an already replicated credential to the local
harness can proceed during an authority partition. Secrets checks the local
file snapshot before replacement, so a harness update can win the race.
Existing legacy rows keep their representation.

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

ABI v1 operation 12 (capability bit 8) authenticates a sealed Git delivery
record and verifies its expected generation in Rust. It returns only the SSH
private and public keys, GitHub token, login and aliases as length-prefixed UTF-8
fields in that order. Each field uses a little-endian 32-bit byte length. Rust
wipes the decrypted record and releases the projection through the normal ABI
free operation. The native reader accepts compact writer-shaped records up to
64 KiB. Other JSON shapes and out-of-bound records use the authenticated Go
projection, as do old ABIs and forced Go. Native authentication, generation
and ABI errors stop delivery. The authorization checks, record format and mesh
wire stay the same. Go holds the projected values for authorized Git clients
and continues to decode the borrowed full record for secret edits.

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
endpoint reports advisory reader readiness. Its sealed_writes_enabled value
reports whether a pinned writer is configured. Each write still requires
a fresh authority check over the complete roster. Raw key bytes stay in
the local gateway.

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

## Fixed authority provisioning

Keep the same user-owned mesh key file on every enrolled gateway, with key
bytes provisioned separately on each node. Issue each node its own client TLS
certificate with its exact stable node ID as the common name. The authority
needs a server certificate valid for its HTTPS endpoint. Provision the SHA-256
hex digest of that certificate's DER SubjectPublicKeyInfo independently on
all members. Keep private keys in user-owned files with owner-only access.

Set `AGENTPACK_VAULT_PROVISION_FILE` to an absolute, local JSON file on each
member. This is the explicit gateway startup opt-in. The `server` block belongs
only on the fixed authority gateway. All paths in the manifest are absolute.

~~~json
{
  "authorityID": "vault-authority-1",
  "endpoint": "https://authority.example.test:7443",
  "pin": "<64 hex digits of server SPKI SHA-256>",
  "member": {
    "certificate": "/owner/vault/member.pem",
    "key": "/owner/vault/member-key.pem",
    "ca": "/owner/vault/server-ca.pem"
  },
  "server": {
    "listen": "100.64.10.2:7443",
    "stateHome": "/owner/vault/authority-state",
    "tls": {
      "certificate": "/owner/vault/authority.pem",
      "key": "/owner/vault/authority-key.pem",
      "ca": "/owner/vault/member-ca.pem"
    }
  }
}
~~~

With all gateways stopped for the cutover, run `ap gateway vault-init
PROVISION_FILE NODE_ID [NODE_ID...]` on the authority machine. Supply the
complete verified mesh roster, including the authority gateway. The authority
state directory must be new. A gateway restart only opens that existing
state and never recreates it. Start every enrolled gateway with its own
manifest and matching mesh key. The startup opt-in persists a fence binding
and creates the local MCP rotation journal. A gateway restarted without the
manifest has no authority client and denies fenced operations.

The authority validates its local registry and freshly probes every other
roster member before granting a sealed write or rotation, before dispatch,
and before a rotation can publish. Each peer must attest to the same full
roster, reader revision, key ID, envelope version and authority pin over its
verified tailnet identity. A missing, downgraded or partitioned member refuses
the entire operation. Authority epoch changes invalidate a concurrent
readiness check, and a pending operation excludes enrollment and roster
changes. Treat the owner-only readiness endpoint as an advisory reader check.

Move all enrolled gateways together to a fence-aware binary. Use the supported
Go database and codec fallbacks in that binary for rollback. The authority
journal and unique TLS identity must stay on the fixed, current authority.
After an ambiguous provider outcome, pause operation and reconcile the
provider result and local journal. Staged MCP OAuth login uses the fenced
exchange described below. Legacy OAuth conversion is an explicit operator
action. The current operator command initializes a new roster. There is no
online roster replacement. Automated recovery requires a local commit receipt.

The log server checks the exact page or oversized batch snapshot for sealed
records, including retained changes for deleted credentials and relayed origins.
Before serving them, it probes the enrolled requester's verified tailnet identity
for a matching reader revision, replication schema, envelope version, and key ID.
Oversized chunks repeat this check. The log endpoint accepts direct mesh
requests only, so a gateway cannot lend its reader capability through generic
node forwarding. A refusal returns a conflict without changes,
a transfer descriptor, or an advancing cursor. Legacy-only pages require no
Vault capability. The serving guard is active independently of staging.

## Staged MCP rotation reservation

The state package exposes this primitive to the staged gateway and tests.
Only explicit provisioning calls PrepareMCPRotations. Ordinary startup and
legacy refresh paths leave its local table untouched. Schema and mesh wire versions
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

Tests use fake machine certificates and OAuth providers. Quiesce older
binaries and external provider writers before admission. Backend rollback
within the fence-aware binary keeps the SQLite journals. A stale snapshot
or a second authority using the same private key can invalidate its grants.
The authority has no automatic failover or restore from an older snapshot.
Separate local tables leave the schema and replication versions unchanged.

### Seal a legacy OAuth connection

Run `ap gateway vault-seal-mcp CREDENTIAL_ID` on a provisioned gateway as the
account that owns the connection. Conversion requires a renewable OAuth
credential with a known provider authentication style. No provider request
is made. The sealed row preserves the credential ID, generation, tokens,
client configuration, and approvals. Rotation can subsequently use the
existing fenced refresh path.

The authority holds membership and other writers while each enrolled peer
proves it has the same row and conflict positions. Unavailable or lagging
peers, older gateways without the proof endpoint, and changed rows cause the
conversion to refuse. Allow replication to catch up before retrying. The
conversion write atomically clears the plaintext client column and seals the
state. Previously replicated plaintext can remain in older log entries,
backups, or copies outside the enrolled mesh. If a gateway stops after the
authority starts the write, inspect the row and reconcile the pending grant
before resuming other Vault operations. Rotation receipts apply to provider
rotation commits.

### Recover a committed MCP rotation

If the rotating gateway committed the credential but the authority missed
its finish request or response, run `ap gateway vault-finish-rotation
CREDENTIAL_ID` on the gateway that performed the rotation. The running
local gateway must have its usual Vault provisioning and the local account
must own the connection. The command returns the operation ID and reserved
generation. It can be repeated after a lost response.

The gateway matches the current sealed row to a local receipt written in
the credential transaction. The original authority validates the operation,
member certificate and epoch before releasing the grant. Receipts stay local
and contain no credentials. Recovery sends no provider requests. Earlier
rotations made before receipt support and provider outcomes without a local
commit remain unresolved. A fresh login or a provider-specific recovery
procedure must establish the actual provider outcome before that grant can
be released.

### Staged authorization-code exchange and recovery

The fixed authority accepts a distinct OAuth exchange grant for the browser
attempt's random login ID. The grant contains no authorization code, OAuth
state, PKCE verifier, or provider credentials. It stays bound to its first
machine and membership epoch. The authority checks all enrolled readers
before it reserves the grant, before it records `started`, and after the
provider returns before it permits publication. Only the caller whose start
commits may exchange the code. A disconnection, process restart, or lost
response after start never reopens the attempt. An unresolved exchange holds
the existing authority fence against other operations.

The gateway publishes the sealed credential, package approvals, and local
commit receipt in one transaction. Recovery verifies the receipt against the sealed row, machine,
attempt and epoch. It sends no provider request and can be repeated after a
lost finish response. A lost provider result without a commit remains pending
for reconciliation. The grant uses the authority's existing operation table
and leaves the replicated credential envelope and reader revision unchanged.
An older authority refuses the exchange kind.

On an explicitly provisioned gateway, the browser uses the existing login
flow. The MCP SDK validates the callback state and issuer and prepares the
PKCE request inside Secrets. Secrets releases one token request after durable
start, refuses redirects and additional requests, and seals the result before
publication. Re-login to a sealed connection advances its generation and seal
revision. Convert an eligible legacy connection before replacing it, or start
a separate sealed connection with a different label.

If the login committed but the finish was lost, run `ap gateway vault-finish-login
LOGIN_ID` from the owning account on the gateway that exchanged the code. The
browser returns that ID in the `oauth_login` query parameter. Recovery returns
the credential ID. The owner can also call `POST /api/mcp/logins/{login}/finish`
on that gateway. Receipts stay local and contain only identity and ciphertext
digest metadata. An unknown provider result without a matching committed row
requires provider reconciliation. Repeating consent cannot release that grant.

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

## Crew credential screening

ABI 1.3 adds op 15 (capability bit 11). The input is one UTF-8 fragment of up
to 32 KiB and the output is a single byte indicating a match. The Go host uses
its detector with older pins, forced Go, or inputs outside that bound. The Rust
host requires the capability and fails the memory write if screening cannot run.
The host separately checks account-scoped stored values with op 10 inside the
write transaction.

The 222 default rules are from gitleaks v8.30.1 under its MIT license
(gitleaks/LICENSE). The TOML SHA-256 is
e163e53b9e7e8a8511e77271e2b323ed057759542a6d988258afe3a1fa329caf.
Run `python3 rustlibs/secrets/gitleaks/generate.py` from the repository root to
regenerate the Rust tables. Use `--check` to verify the checked-in bytes. The
pinned normalization data preserves the original regex spelling and the order
of deduplicated stopwords. The generated header records the original generator.
Run `cargo t -p ap_secrets` to validate the tables against the synthetic corpus.
The corpus contains upstream examples and supplemental cases for the two
Dropbox rules. Its original capture script remains in checkout `cd114a0b`.

The dependency gate permits regex-automata 0.4.19 solely in ap_secrets with
std, syntax, hybrid and nfa-pikevm. Each handle builds its matchers and primes
bounded DFA and PikeVM scratch once. The allocation test exercises repeated
calls and changed inputs through direct, encoded, and rejected matches. The
pre-cutover qualification compared the library with Go on all 6,789 corpus and
codec fragments.

Run scripts/rust-budgets.sh ap_secrets to enforce the existing 10 s clean
build and 1 s warm check ceilings. On the shared macOS arm64 host with Rust
1.99.1, the three-trial clean-build median for a60f22df before screening was
15.590 s (22.38, 15.59, 14.40 s). The screening build's median was 19.412 s
(+3.822 s across these runs) and the warm edit check median was 0.339 s.
Both clean-build measurements exceeded the ceiling while the host was shared.
The dependency gate and the warm check passed.
