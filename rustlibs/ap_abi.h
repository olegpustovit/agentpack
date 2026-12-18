#ifndef AP_ABI_H
#define AP_ABI_H
#include <stddef.h>
#include <stdint.h>

typedef struct { uint8_t *ptr; size_t len; } ap_buf;
typedef struct {
    uint32_t size;
    uint16_t abi_major, abi_minor;
    uint64_t caps;
} ap_abi_info;

/* Every libap_* cdylib exports, with its prefix:
   int  ap_<name>_abi(ap_abi_info *out);
   int  ap_<name>_open(void **out);
   int  ap_<name>_call(void *h, uint32_t op, const ap_buf *in, size_t nin, ap_buf *out, size_t nout);
   void ap_<name>_free(ap_buf buf);
   void ap_<name>_close(void *h);
   uint64_t ap_<name>_alloc_count(void);
   abi_major is 1. Return 0 ok, 1 unsupported, 2 failed.
   PM outputs are valid after close and can be freed on another thread.
   Each output must be returned exactly once through ap_pm_free.
   PM caps bit n-1 advertises op n. Ops 1–3 are also implicit for legacy
   PM libraries with abi_minor 0 and caps 0. Ops 4–22 introduced minor
   revisions 1–19 respectively. Op 10 is advertised only on Linux, op 21
   only on Unix, and op 22 only on Windows.
   pm ops: 1 digest (in[0] directory path, out[0] digest bytes),
           2 lock_check (in[0] pack.lock bytes),
           3 cache_verify (in[0] directory, in[1] expected digest; 3 mismatch),
           4 stage_files (in[0] directory, out[0] NUL-terminated relative paths),
           5 archive_link (in[0] clean relative parent, in[1] target; 3 reject),
           6 resolve_wave (in[0] NUL-terminated pending module IDs, out[0] unique IDs),
           7 resolve_edge (in[0] flags byte then merged exact commit, in[1] resolved commit;
             flags: 1 queued, 2 resolved, 4 previously exact; out[0] action byte:
             0 keep, 1 enqueue, 2 repin, 3 conflict),
           8 archive_entry (in[0] flags byte then clean relative parent, in[1] link target;
             flags: 1 below link, 2 directory, 4 symlink, 8 executable; out[0] action byte:
             0 skip, 1 directory, 2 file, 3 symlink, add 4 for executable file fallback),
           9 stage_classify (in[0] NUL-terminated clean virtual paths, in[1] bare skill name;
             out[0] one NUL-terminated result per path: empty skip, m markdown, s + copy path),
           10 stage_snapshot (in[0] directory, out[0] NUL-terminated metadata digest
             followed by NUL-terminated regular relative paths; links use fallback),
           11 resolve_candidate (in[0] zero or more eligible versions, each encoded as four
             little-endian uint64 values: input index, major, minor, patch; then a NUL-terminated
             prerelease string. out[0] little-endian uint64 selected index, or MAX for no eligible
             candidate. Returns 1 for tied highest precedence to preserve host tie behavior),
           12 archive_package_root (in[0] NUL-terminated candidate directory paths, deepest
              first with empty record for repository root; in[1] NUL-terminated archive paths
              relative to repository root. Out[0] little-endian uint64 first marked directory's
              index, or the candidate count when no directory matches),
           13 archive_header (in[0] op 8 type/execute flags followed by the tar name,
              in[1] selected repository-relative prefix, in[2] link target. Out[0] action
              as in op 8, followed by little-endian uint64 offset into the tar name,
              excluding the flags byte. Skip has offset 0. Strip one trailing slash
              from selected names. Return 1 for paths requiring host canonicalization),
           14 manifest_stubs (in[0] source plugin.json bytes, out[0] canonical JSON for
              the Claude/Codex stub, one NUL byte, then canonical JSON for the Cursor stub.
              Returns 1 to defer parsing and diagnostics to the host),
           15 project_manifest_stubs (in[0] resolved project name, in[1] resolved version,
              in[2] description, all UTF-8 bytes. Out[0] has the same two-part framing as
              op 14. The Cursor display name is the project name. Returns 1 for invalid
              UTF-8 or an empty name or version),
           16 stage_overlay (in[0] zero or more records: kind byte p for plugin,
              s for skill, o for other, then five NUL-terminated fields: cache key,
              owner, repo, commit, path. in[1] NUL-terminated disabled cache keys.
              Out[0] one flag byte per record in input order: 1 disabled by exact key,
              2 shadowed, 4 disabled only by the legacy first 16 bytes of the key.
              Disabled plugins still shadow skills in their locked repository tree),
           17 lock_pins (in[0] mode byte: 0 effective records, 1 decoded project records.
              Then zero or more records: an ASCII hash presence byte (0 or 1) and nine
              NUL-terminated fields: module, kind, URL, owner, repo, path, commit,
              cache_key, content_hash. An absent hash has an empty field. Mode 1
              validates hashes and treats v1 as absent before checking pins.
              Out[0] tag byte followed by a little-endian uint64: 0 accepted with
              legacy-hash count, or rejection with zero-based package index:
              1 missing GitHub pins, 2 inconsistent pin (append 64 expected cache-key
              bytes), 3 malformed content_hash, 4 unsupported package kind. Status 1
              means the identity needs host canonicalization. Status 2 means malformed wire),
           18 prepare_tree (in[0] caller-owned, exclusively held temporary package directory,
              in[1] expected digest or empty. Normalizes applicable vendor stubs and legacy
              MCP configuration, checks package layout, and hashes the prepared tree.
              Status 0 returns kind byte (1 skill, 2 plugin) then sha256-tree-v2 digest bytes.
              Status 3 returns the same output with the actual digest on mismatch.
              Status 4 means invalid package layout. Status 1 leaves the directory untouched
              and defers unsupported layouts or parsing to the caller. Status 2 may return
              a UTF-8 I/O diagnostic and leave partial writes in the temporary directory.
              Only status 0 authorizes the caller to consider cache promotion),
           19 prepare_project_tree (same path, digest, output and statuses as op 18.
              With two inputs, status 5 means the tree is untouched and the caller
              must validate agentpack.toml, including all fields and host defaults.
              Retry the same exclusive tree with three additional UTF-8 input buffers:
              effective project name, version and description. The caller supplies
              only metadata validated from this tree. Vendor manifests take precedence),
           20 materialize_marketplace (in[0] exclusive immutable catalog directory;
              in[1] exclusive empty destination directory outside it; in[2] NUL-separated
              validated relative provider directories in overlay order, no trailing NUL.
              Status 0 means the merged tree is ready for package preparation. Status 1
              defers unsupported layouts, including links, leaving the destination empty.
              Status 2 may return a UTF-8 diagnostic and leave partial destination files.
              The caller owns cleanup and promotion. Source bytes are never changed),
           21 materialize_linked_marketplace (same inputs and outputs as op 20.
              Follows relative POSIX links within the catalog, skipping dangling
              links and directory cycles. Defers paths crossing the catalog root,
              other unsupported links, and over-budget walks before copying),
           22 materialize_windows_links (same inputs and outputs as op 20.
              Follows relative Windows file and directory symlinks with ordinary
              path components. Defers junctions, absolute and volume-relative
              targets, unsupported lexical paths, and other reparse points before copying),
           23 decode_project_lock (in[0] raw UTF-8 project pack.lock. Status 0 returns
              a camelCase JSON lock record with effective version, project metadata,
              disabled plugins, packages, MCP servers and any nested npm trees. Omitted
              TOML values are omitted from JSON. V1 content hashes are omitted and
              counted in legacyContentHashes. Status 1 defers syntax needing the full
              TOML decoder. Status 2 may return a JSON error record with an error key
              versionConflict, unsupportedVersion, invalidKind, or malformedHash, and
              associated value, zero-based package index, and module as applicable.
              The caller checks decoded package pins before cache access),
           24 decode_project_manifest (in[0] raw UTF-8 agentpack.toml; in[1] UTF-8
              project-directory basename used as a fallback display name. Status 0
              returns a JSON manifest with effective name, version and description,
              nameDeclared, dependencies (each with a short or table field), modes,
              and optional MCP settings. Pass the effective metadata to op 19 after
              it requests project validation. Status 1 leaves other TOML forms and
              app/environment declarations to the host parser. Status 2 may return
              a JSON invalidModeBase error with the mode and its rejected value).
   ABI 1.24 op 27 resolves a Git ref from UTF-8 ls-remote text in in[0] and
   a ref in in[1]. Status 0 returns a lowercase 40-byte SHA or no buffer on
   a miss. ABI 1.25 op 28 takes GitHub owner, repository, path, and commit and
   returns the 64-byte package cache key. Non-ASCII owner/repo/commit defers.
   ABI 1.26 op 29 takes UTF-8 ls-remote text and returns sorted NUL-terminated
   tag name and SHA pairs, preferring peeled refs. An empty set has no buffer.
   ABI 1.27 op 30 renders the staged manifest on Linux amd64/arm64 and macOS.
   Inputs are the project .agents path and sorted NUL-separated target/root
   pairs. The successful result is the UTF-8 .staged.json document. The host
   owns publication. An unsupported tree defers to the host's snapshot.
   ABI 1.28 op 31 copies selected user configuration entries into an existing
   scratch directory on Linux amd64/arm64 and macOS. Inputs are absolute source
   and destination paths and NUL-separated immediate entry names. Ordinary
   files keep their mode with owner read and write enabled. Links and other
   unsupported layouts defer before writes. The host owns the transaction.
   ABI 1.31 adds linked inventory to op 4. With in[1] bare or plugin, inventory
   walks the cache entry and follows contained links. Plugin mode follows links
   under artifact component directories only. With in[1] follow, in[2] is a
   component path and in[3] its virtual prefix. Each output record starts with
   f and a NUL-terminated virtual file path followed by its NUL-terminated real
   path relative to the package root, or with a warning letter m (missing link),
   o (outside package), c (cycle), d (depth limit) and a NUL-terminated path.
   Paths are bytes. The one-input regular-file form is unchanged.
   Ops 6 and 29 accept a second input sized. They use little-endian uint32 byte
   lengths before each module or tag field, so empty and arbitrary byte fields
   are representable. Op 11 accepts first-on-tie to select the first eligible
   version among those of equal precedence. Op 27 accepts raw ref bytes. Op 28
   applies Go-compatible Unicode lowercase to malformed coordinates as well.
   Op 23 accepts library-snapshot as a second input to retain legacy hashes.
   Op 24 accepts an opaque directory basename and returns nameFromDirectory
   when the caller must use those bytes as the effective name.
   ABI 1.32 accepts sized as a third input to op 16. The record kind is
   unchanged. The five record fields and disabled keys use uint32 byte lengths.
   In op 17, mode bit 1 enables the same sizing. The ASCII hash presence byte
   is inside the first field, just before the module bytes.
   With materialize-marketplace after their original inputs, ops 19 and 25
   can return status 6 when a catalog must be materialized. The host resolves
   the catalog and retries on the prepared provider tree. Metadata fields
   after this option accept raw name, version and description bytes, as does
   op 15.
   In op 23, project-diagnostics and library-snapshot-diagnostics select the
   existing legacy-hash policies and return JSON errors for malformed TOML.
   In op 24, project-config-diagnostics includes app and environment records
   and returns structured syntax and project configuration errors.
   Manifest decode output is caller-owned sensitive configuration. It may include
   MCP env, header and OAuth values and must stay out of logs.
   PM capability bit 32 advertises Windows executable streams for tree digest,
   verification, and preparation.
   PM capability bit 33 advertises Windows listing in op 4 with reparse points
   and non-UTF-8 names deferred to Go. Feature bits are separate from op bits.
   PM capability bit 34 allows concurrent calls on an open handle. The host can
   keep the handle open across calls to reuse parser scratch. Outputs remain
   independently owned until free, including after the handle closes.
   DB ABI 1.1 capability bit 11 advertises op 38. Inside a writer transaction
   it persists the host-planned replicated row mutation, field clock, and
   registry version. The first input is SQL followed by nine typed clock
   parameters and the mutation parameters. Success has an empty data buffer,
   or byte 1 if a row constraint rejected the mutation. A bookkeeping error
   requires rolling back the transaction.
   DB ABI 1.2 capability bit 12 advertises op 39. Call on an open writable
   handle outside a transaction with one empty input and one error output.
   The operation owns the transaction and initializes an empty main database.
   A current schema version is a no-op. Errors use the usual SQLite status
   prefix and leave existing state intact.
   DB ABI 1.3 capability bit 13 advertises op 40. In a writer transaction,
   pass put, delete, or prune, then typed event key, HLC, node, origin,
   ingestion version, session ID, and sequence. Put ends with a typed body.
   The data output is byte 1 if accepted or 0 if its clock lost. The second
   output is the usual error frame. The caller verifies archive proofs and
   rolls back the transaction on error. Op 37 remains available.
   DB ABI 1.4 capability bit 14 advertises ops 41 and 42 in a writer transaction.
   Op 41 prepares the deferred queue in arrival order with one empty input.
   Its columns are deferred ID, origin, sequence, session JSON, change JSON,
   and ingestion batch ID. Bind and step through the prepared-statement ABI.
   Op 42 takes an empty buffer, typed ingestion batch ID, origin, sequence,
   rejection count, then the rejection reasons and retained relay rows in
   source order. Each row has table, key, column, value, HLC, node, owner,
   owner HLC, and operation. It replaces that batch's relay rows and records
   its quarantine entries. It returns one error output. Roll back the page
   on error. Op 36 completes the replay and records visibility.
   DB ABI 1.5 capability bit 15 advertises op 43 in the page transaction.
   Pass an empty buffer, typed reserved batch ID, 16-byte origin blob,
   sequence, session JSON, change JSON, and relay rows in source order
   with the same nine fields as op 42. For an immediately applied batch,
   pass two typed NULLs in place of the deferred JSON. A batch with no
   accepted rows still advances the origin position. The operation retains
   the deferred payload if present, writes the relay rows, and advances the
   position monotonically. It returns one error output. Roll back the page
   on error.
   DB ABI 1.6 capability bit 16 advertises op 44 in the page transaction.
   Pass an empty buffer, typed cursor mode (0 source cursor, 1 origin
   position), a 16-byte source blob, the next sequence, then zero or more
   typed rejection version and reason pairs. Mode 0 accepts typed NULL as
   the source for an untracked apply and skips quarantine and cursor writes.
   The operation records quarantine, updates the cursor monotonically, and
   clears apply mode in that order. It returns one error output. Roll back
   the page on error.
   DB ABI 1.7 capability bit 17 advertises op 45. On one writable handle,
   pass one input (BEGIN, COMMIT or ROLLBACK) and one error output. BEGIN
   acquires the immediate transaction and pauses capture. Op 44 must succeed
   before COMMIT. On any failure, including a failed BEGIN or COMMIT, call
   ROLLBACK on the same handle. It is safe after an automatic rollback and
   leaves transactions started outside op 45 alone. While using op 45,
   use its actions exclusively for the outer transaction.
   DB ABI 1.8 capability bit 18 advertises op 46 in a writer transaction.
   Pass an empty buffer, typed peer ID (or NULL for collection without an
   acknowledgement), origin blob, and sequence. The operation monotonically
   advances the acknowledgement when provided and collects acknowledged
   tombstone clocks and obsolete archive bodies. Immutable delete log entries
   are retained. It returns one error output. Roll back on any error.
   DB ABI 1.9 capability bit 19 advertises op 47 in a writer transaction
   with apply mode already set. Pass an empty buffer followed by the typed
   text journal ID, edit JSON, and body. It enables capture for the local
   insert, skips existing or acknowledged edits, then restores apply mode.
   The outputs are the op 3 result (row ID and change count) and error frame.
   Roll back the transaction on any error. Op 35 remains available.
   DB ABI 1.10 capability bit 20 advertises op 48 in a replication writer
   transaction with capture paused. The caller authorizes the change and
   decides that its clock won. Pass put or delete, then typed table, wire
   key blob, column, HLC,
   node, origin blob, ingestion batch ID, credential revision, and decoded
   primary key values in schema order. Put appends the value for a concrete
   column. Use -row for a row marker and -1 for a delete. The operation reads
   keys and defaults from the captured main table. Data and error outputs
   follow op 38. Roll back on any error. Op 38 remains available.
   DB ABI 1.11 capability bit 21 advertises op 49 in the replication writer
   transaction. Pass an empty buffer, then typed table, wire key blob, column,
   incoming HLC, node, ingestion batch ID, credential revision, effective HLC
   and effective node. The effective stamp gates the row tombstone. The
   incoming stamp and revision rank the field. Read live clocks and any
   retained immutable delete on this transaction. Return one byte (0 blocked
   by tombstone, 1 loses, 2 wins) and the standard error frame. The caller
   applies authorization and domain policy and rolls back on error.
   DB ABI 1.12 capability bit 22 advertises op 50 in the replication writer
   transaction. Pass an empty buffer, typed session ID (text or integer),
   claimed owner text, observed owner HLC, change HLC, and session-insert
   flag (0 or 1). The operation reads the current owner and generation and
   verifies historical ownership against the relay log when required.
   Return one byte (0 reject, 1 allow, 2 await handoff) and the standard
   error frame. The caller validates the wire and rolls back on error.
   DB ABI 1.13 capability bit 23 advertises op 51 in the replication writer
   transaction. Pass an empty buffer, typed Crew thread ID (text or integer),
   original wire key blob, claiming node text, 16-byte origin blob, change
   operation text, and owner HLC. It allows a first claim, the recorded
   owner, the originating site's binding, or a competing legacy adoption
   with historical proof. Return one byte (0 reject, 1 allow) and the
   standard error frame. The caller validates the wire and rolls back on error.
   DB ABI 1.14 capability bit 24 advertises op 52 in the replication writer
   transaction. Prepare it with one empty buffer, then bind the wire key
   blob, decoded email key, and incoming legacy incarnation using op 5.
   Step with op 6. The result is the creation HLC and node for the matching
   unassigned account, or no rows. The caller uses the creation stamp for
   the tombstone check and field clock while retaining the original wire
   stamp for ranking and relay. Finalize the prepared statement as usual.
   DB ABI 1.15 capability bit 25 advertises archive reads in the replication
   writer transaction. Prepare ops 53–55 with an empty buffer, then bind
   with op 5 and step with op 6. Op 53 accepts the wire key blob and returns
   its stored archive clock text, if present. Op 54 takes the wire key,
   decoded session ID and sequence, and returns the live body, HLC, node and
   origin for a live event with a clock. Op 55 takes a decoded session ID
   and returns whether a locally owned, unfinished turn blocks archiving.
   The caller validates archive proof JSON and preserves newer live edits
   before pruning. Finalize the prepared statements as usual.
   DB ABI 1.16 capability bit 26 advertises op 56 in the replication writer
   transaction. Prepare it with an empty buffer, then bind the decoded
   Crew memory ID, whether the incoming state is forgotten, and whether
   field arbitration favored the incoming state (two integers, 0 or 1).
   Step for one boolean column. A forgotten state always beats a non-forgotten
   state. If both agree, the result follows field arbitration. The caller
   validates the incoming state and excludes blocked tombstones before lookup.
   Finalize the prepared statement as usual.
   DB ABI 1.17 capability bit 27 advertises op 57 within an op 45 page.
   With one error output, pass BEGIN or ROLLBACK with no parameters, or
   RELEASE with the highest accepted typed HLC (0 if none). BEGIN opens one
   batch savepoint. ROLLBACK discards its changes and closes it. RELEASE
   merges a positive HLC and closes it. Close the batch before op 44.
   If op 57 fails, roll back the enclosing page with op 45.
   DB ABI 1.18 capability bit 28 advertises op 58. Prepare with an empty
   input, then bind the origin and advertised sequence with op 5. Step for
   one boolean that is true if the origin is behind or any deferred work
   exists. The probe is read-only and can run before a writer transaction.
   Finalize the prepared statement as usual.
   DB ABI 1.19 capability bit 29 exports ap_db_call_borrowed with the same
   arguments and wire as ap_db_call. The handle owns its outputs until the
   next call or close on that handle. Copy outputs before reusing the handle
   and never pass a borrowed buffer to ap_db_free.
   secrets ops (libap_secrets_ prefix):
           1 seal (plaintext, key, nonce), 2 open (sealed, key),
           3 record put (plaintext, key, nonce, aad),
           4 record get (sealed, key, aad). Capability bit 0 advertises 3/4.
           Key: 32 bytes. Nonce: 24 random bytes, unique per key.
           Sealed: nonce || ciphertext || tag. Record AAD must be nonempty.
           5 keychain_modified (cap bit 1; attribute text -> 14 UTC digits or empty),
           6 oauth_authorization (cap bit 2; token_type, access_token -> Authorization value),
           7 github_redaction (cap bit 3; text, token -> text with raw and Basic token redacted),
           8 mcp_environment (cap bit 4; name, value -> name=value),
           9 mcp_headers (cap bit 5; sorted UTF-8 name/value pairs -> canonical JSON object),
           10 mcp_vault_screen (cap bit 6; UTF-8 text + tracked literals -> 0 or 1 byte),
           11 agent_sign_in_decode (cap bit 7; unescaped base64 -> decoded bytes),
           12 git_delivery (cap bit 8; sealed, key, aad, le-i64 generation -> framed UTF-8
              ssh_private, ssh_public, gh_token, gh_login, aliases...; status 3 compat),
           13 oauth_delivery (ABI 1.1, cap bit 9; same inputs -> access-present byte + 7
              framed fields: authorization, status, renewer, headers, env, issued_at, expiry;
              status 3 compat, status 4 invalid payload),
           14 static_mcp_delivery (ABI 1.2, cap bit 10; same inputs -> 4 framed fields:
              status, updated_at JSON, headers map, env map; each map is empty for null/absent
              or 0x01 followed by framed UTF-8 key/value pairs; status 3 compat, status 5
              generation mismatch).
   Grok harness ABI 1.1 uses typed inputs. Op 10 selects the session profile
   JSON constant from a method. Op 11 takes method and an object-params
   flag (true/false), returning unchanged, drop, or session/update.
   Op 12 takes home, workspace, yolo (true/false), then user argv.
   Op 13 takes the isolated login home. Their output is the NUL-delimited
   tag plan, one (op 12) or two (op 13) environment entries, then argv.
   Ops 1–5 remain available. Ops 6–9 return unsupported for Go fallback.
   OMP ABI 1.1 op 6 takes a method and four true/false presence flags:
   prompt, steering text, metadata text, metadata message. It returns
   steering-prompt, steering-text, prompt-text, prompt-message, or unchanged.
   Codex ABI 1.6 op 13 takes the agent name, description and instructions and
   returns agent, a NUL separator, and canonical custom-agent TOML.
   Cursor ABI 1.3 op 10 takes the staged bundle name and returns the marketplace
   manifest, plugin manifest and README separated by NUL bytes.
   Cursor ABI 1.1 op 5 takes a cursor/ method and true/false for a non-null
   request ID. It returns drop, or a notice kind optionally followed by
   NUL and the forwarded method. The caller retains JSON framing.
   out buffers belong to the lib until ap_<name>_free.
*/
#endif
