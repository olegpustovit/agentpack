# Codex adapter qualification

The ABI 1.1 candidate was built from 4539377483d30ac896593cf56f68babdb1adbfcf,
integrated as b69bde609006b5959e25bf2efb7b553ffa631b50. Terminal argv and isolated
login, device login, ACP configuration and retry notices ran with the candidate,
published ABI 1.0 library and forced Go. All five published SHA-256 values
matched the manifest for lib/harness/codex/v0.1.0.

| Target | Candidate SHA-256 | Qualification |
| --- | --- | --- |
| Linux AMD64 | 56c930116f519c011d0026b46b07be6963e66fd4e18d2b8879fd099841c38d6e | Release ABI smoke, Rust release tests, Go parity and full Codex and registry packages passed. |
| Linux ARM64 | b66ee103a9b9efa03c6365c124855f50a2b687ef8f7aaf4a81862b805ef1c80c | Release ABI smoke and Go parity passed on Oracle. |
| macOS ARM64 | 7299ba0ad91bfbebe8a5c5ae8d04685717b2121fd6fbd79676c71f7a2f551046 | Release ABI smoke, Rust release tests, Go parity and strict ad hoc signature verification passed. |
| macOS AMD64 | 68c10a19ffaac8be9bf8163675688d0752c52dfcd7a4589ba6ef30fb91adacf3 | Cross-built on the Mac mini. Runtime awaits an Intel runner or Rosetta. |
| Windows AMD64 | 9edd5ad10ef6c6ad3778aab84f491049bdde89e1a05355237f0c3a714b9ef2e5 | Release ABI smoke, MSVC Rust release tests and Go parity passed. |

Desktop build inputs and disk headroom are recorded in the [Claude qualification](../harness_claude/README.md).
These fixtures used isolated homes and simulated CLI login and ACP. Developer
ID signing and notarization are release gates.

## Paired Linux ARM64 setup

Oracle had 87 GiB free on December 14, 2026. The baseline was
f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f and the candidate was
4539377483d30ac896593cf56f68babdb1adbfcf. Both used official PM 0.1.2 with SHA-256
e2484df09f3f2fe9fac3976b0705b615e65d94410d6b332c17a9fe2aee9dbfff.
The baseline had the official ABI 1.0 Codex library available and the candidate
had the ABI 1.1 build. The setup benchmarks stop before CLI invocation.
Each pair used the 32 MiB fixture, GOMAXPROCS=2, -test.cpu 2 and -test.benchtime
20x. The order alternated after two one-second idle readings per pair of
94/97%, 98/98%, 97/95%, 98/96%, and 97/97%.

| Benchmark | Baseline samples (ns/op) | Candidate samples (ns/op) | Baseline / candidate median (ms) | Budget (ms) |
| --- | --- | --- | ---: | ---: |
| MaterializationHome | 629828, 717923, 648816, 640272, 637010 | 629372, 656228, 663584, 649548, 654460 | 0.640 / 0.654 | 1 |
| CodexSetup/cold | 17323856, 17844324, 17017556, 18358473, 17936464 | 17610540, 17062079, 18566799, 18620573, 17430391 | 17.844 / 17.611 | 20 |
| CodexSetup/warm | 354944, 388097, 420273, 349652, 388035 | 330402, 337232, 339186, 584068, 589556 | 0.388 / 0.339 | 1 |

All candidate samples met the setup budgets. The fixture binaries had SHA-256
7792b92c8d0f17e2d5f470236a67c5ee653cd0b448e12a144878534345d46b7c for the baseline
and 8971f983728cc99bb39993395ce0dc024753264ef7be33a42f95274cd34aa368 for the candidate.

## Terminal auth exit, ABI 1.2

The candidate was built from 503c59e9ff08b9e680b2f14efc0dc5ad53633d48,
integrated as ff11d6b6. The release ABI smoke and Go fixtures passed on Linux
AMD64 and ARM64, macOS ARM64, and Windows AMD64 using the exact candidate,
ABI 1.1 candidate, published ABI 1.0, and forced Go. The fixtures verified
restoring the staged auth link after exec and removing the credential after a
top-level logout. All file and keychain operations run in the Go host.

| Target | ABI 1.2 candidate SHA-256 |
| --- | --- |
| Linux AMD64 | e4cfc97ee0c97840c51db48d427608da99007e082ae79f42d1a3a3ce42a0c10b |
| Linux ARM64 | 05d97506edade390b060bd741392e69cfd80bb98130ef8198c6b1d039a25c977 |
| macOS ARM64 | 9604b0b76400a5c7c6e4eddfc4a598e6a360dcc1e3b7df1d0271fdc1856dd85a |
| macOS AMD64, cross-built | cc08f5a1ea0c3cfddf1a3162538f4bb7964a3c07bbe6151ce3ed8ab11b8c7e2a |
| Windows AMD64 | 2062b3e192043e76640515444d0a34778c790e35c9258359ca0cb97317b6f0c2 |

The desktop subset source archive SHA-256 was
7cc897cc70539dd3ed53bce508afce72a34d42dfb74230c4ddd82924d96b3699. Mac had 30 GiB
free. Windows had 22.98 GiB free before and 22.70 GiB afterward. Oracle had
88 GiB free. Release is coordinating Intel runtime separately from this run.

## ACP rollout recovery, ABI 1.3

Candidate b41abddd5a19f51b682afdc125099ea337914bb7 moves the selection of tool input
fields, character limit, and recovery message to the adapter. The Go host retains
JSON spans, locks, backups, history index reset and atomic file replacement.
Only the call kind and character count reach the adapter. The fixture compares
complete repaired lines and byte offsets for a function call, a compacted custom
tool call, unrelated tool output, and a UTF-8 input of exactly 1,048,576 characters.

| Target | ABI 1.3 candidate SHA-256 |
| --- | --- |
| Linux AMD64 | 3684e10bc1a08fd85432186fb4c9fe38194b08c897bd1775c9c6cfbbcec99538 |
| Linux ARM64 | 72cf3902baa1d79e0fd8dbb0a94343ce8ac1cca009fbdbef4a9b1f7d0d1b2ea1 |

Both targets passed release ABI smoke and parity through ABI 1.3, ABI 1.2,
ABI 1.1, published ABI 1.0, and forced Go. Linux AMD64 also passed the full
Codex and registry suites using the ABI 1.3 library, including the durable
rollout backup and busy writer checks. Oracle had 87 GiB free before runtime
and 88 GiB after scratch cleanup.

### ABI 1.3 desktop verification

On December 14, 2026, the Mac mini and kyiv-win-1 built the exact ABI 1.3 crate
from b41abddd5a19f51b682afdc125099ea337914bb7, integrated as e6cbcd28. The
isolated offline source archive SHA-256 was
2fc8e420d28d10570f7e900fd6c7a4a6024c2b72101fdc94a8a8f881f15a32b6.

| Target | ABI 1.3 candidate SHA-256 | Result |
| --- | --- | --- |
| macOS ARM64 | 8df3519e8fc254734352461502a8394ef0fe052cea5abf3645f6713c495ce3f0 | Release ABI smoke, Rust release tests, Go parity, and strict ad hoc signature verification passed. |
| macOS AMD64 | 1130befd0c88a12c31e74643e4f8db5b04ee14cdb6c3b213d54af6cbedefc4ce | Cross-built on the Mac mini. Hosted Intel execution is coordinated with Release. |
| Windows AMD64 | f126b36a019bd9f35b705b77ae170a351364c39d1533f3ac3cbeed531706e02f | Release ABI smoke, MSVC Rust release tests, and Go parity passed. |

Both native runs compared the candidate with ABIs 1.2 and 1.1, the
checksum-verified published ABI 1.0, and forced Go. The Mac had 30 GiB free
during testing and 31 GiB after scratch cleanup. Windows C: had 25.65 GiB before
and 25.47 GiB after the test, above the 8 GiB reserve.

## Account usage probe, ABI 1.4

The host resolves Codex, prepares its credential home, manages the stdio
subprocess and 15-second deadline, and decodes the JSON-RPC response into typed
fields. The adapter owns the request sequence, bucket selection and ordering,
plan selection, percentage and duration normalization, and window labeling.

- Operation 11 without inputs returns five NUL-separated fields. The first is
  the CLI subcommand, the second the reply ID, and the next three the request
  lines in send order.
- Operation 11 with inputs starts with a boolean indicating whether the first
  bucket is the legacy singleton. Each bucket carries its key, plan type, and
  three fields for each of its primary and secondary windows. The window
  fields are used percentage, duration in minutes, and Unix reset seconds.
  An empty percentage denotes an absent window. Empty duration and reset
  fields denote absent values.
- The reply starts with a `plan` tag and the selected plan's zero-based input
  bucket index, or an empty field if no plan was reported. Each window then
  carries its bucket index, slot, label suffix, used and remaining percentages,
  optional duration in seconds, and optional Unix reset seconds. Indices let
  the host recover original names and plan text, including embedded NULs.
  Older libraries and forced Go use the existing host implementation.

| Target | ABI 1.4 candidate SHA-256 from e6d01ef74f1bd4c4306c67bfed0a0fb65b05e4f1 |
| --- | --- |
| Linux AMD64 | fb72f460e5aee47179e308b9cef9059b7ecd71611ac9344ebcd323ce16885823 |
| Linux ARM64 | 182885e30e879bb2a356286bfb24e8dd9ddaf2bbf4d894c8fbf88e884dd41c9a |

Both release libraries passed ABI smoke and Go parity against ABIs 1.3, 1.2,
1.1, the checksum-verified ABI 1.0 from `lib/harness/codex/v0.1.0`, and forced
Go. The app-server fixture checks the command, all three request lines, auth
isolation, and normalized reply. The native tests also check malformed ABI
fields, legacy bucket selection, ordering, and the host's JSON behavior with
case variants and duplicate fields. Linux AMD64 passed the full Codex and
registry suites and the crate's Rust release tests. The repository dependency
gate (`cargo run --locked --offline -p ap_gate -- deps` in `rustlibs`) passed.
Oracle had 87 GiB free before runtime and after scratch cleanup. ABI 1.4
desktop runtime and ABI 1.3 hosted Intel runtime remain open.

## ACP bootstrap, ABI 1.5

Operation 12 advertises capability `0x800`. It accepts two UTF-8 fields,
`true` or `false` for replacing native subagents and enabling Code Mode,
in that order. The reply returns nine NUL-separated fields.

1. Exact adapter package pin, `@agentclientprotocol/codex-acp@2.8.0`.
2. Whether the adapter queues prompts during a turn.
3. Whether it accepts native steering during a turn.
4. The `CODEX_HOME=` environment prefix for the leased home.
5. The `CODEX_CONFIG=` environment prefix for the merged settings object.
6. The optional key `agents.enabled`. Set it to false when present.
7. The optional key `model_catalog_json`. Set it to the filtered catalog path when present.
8. The `mcp_servers.` prefix for staged Code Mode server names.
9. The `.enabled` suffix. Set each key built from fields eight and nine to false when enabling Code Mode.

Go verifies the pin against its existing preflight pin. The host resolves the
adapter, leases the staged home, merges settings, constructs the process, and
handles I/O. Operation 6 retains its six-field policy for existing hosts and
for rollback to ABI 1.1–1.4. Published ABI 1.0 and forced Go use the host policy.

| Target | ABI 1.5 release SHA-256 from 6ce2c37c4d41cb70c13eb44ce4f25e1b89fd4b72 |
| --- | --- |
| Linux AMD64 | 3160ccc895fb76ba9c7cfd53693fa411188b13fd8e658aa18e81a8f80dac78dd |
| Linux ARM64 | 953685d70fc367650e3d43c3dd2578532656611e1026e556f19c055065ffbab2 |

Both runtime targets passed release ABI smoke and parity with ABI 1.5, 1.4,
1.3, 1.2, 1.1, checksum-verified ABI 1.0 from `lib/harness/codex/v0.1.0`, and
forced Go. All seven subprocess cases ran a local Node adapter that checked
its leased home and Code Mode settings and sent an ACP retry frame through
the host adapter. The candidate had to dispatch operation 12 without falling
back to operation 6. Linux AMD64 also passed the full Codex, registry, and sync
packages, the scoped release qualification script, and Rust release tests.
The Rust bootstrap operation allocated zero bytes in its warm call check.
The repository dependency gate (`cargo run --locked --offline -p ap_gate -- deps`)
passed. Oracle had 87 GiB free before runtime and after scratch cleanup. Desktop
runtime remains unqualified for ABI 1.5. The fixture uses no live Codex account.

### Paired ARM64 setup

Five alternating pairs on Oracle compared `318d8a9ae6736025f4199359233550acfa0db836`
with the ABI 1.4 library and `6ce2c37c4d41cb70c13eb44ce4f25e1b89fd4b72` with ABI
1.5. Both used official PM 0.1.2, SHA-256
e2484df09f3f2fe9fac3976b0705b615e65d94410d6b332c17a9fe2aee9dbfff.
Each pair began after two consecutive one-second readings above 85% CPU idle.
The observed readings ranged from 91.5% to 99.0%. The first cold ACP candidate
sample was 0.437 ms and remains in the median calculation.

| Benchmark | Before samples (ms) | After samples (ms) | Median before → after (ms) | Budget (ms) |
| --- | --- | --- | ---: | ---: |
| ACP adapter cold | 0.300, 0.296, 0.301, 0.285, 0.293 | 0.437, 0.303, 0.309, 0.314, 0.307 | 0.296 → 0.309 | |
| ACP adapter warm | 0.195, 0.224, 0.211, 0.229, 0.210 | 0.194, 0.240, 0.217, 0.230, 0.226 | 0.211 → 0.226 | |
| Codex sync cold | 18.181, 17.956, 18.469, 18.751, 18.480 | 18.774, 18.422, 18.683, 19.651, 19.893 | 18.469 → 18.774 | <20 |
| Codex sync warm | 0.375, 0.502, 0.681, 0.378, 0.364 | 0.403, 0.380, 0.380, 0.539, 0.375 | 0.378 → 0.380 | <1 |
| Materialization home | 0.776, 0.715, 0.711, 0.720, 0.717 | 0.703, 0.838, 0.700, 0.768, 0.716 | 0.717 → 0.716 | <1 |

Cold ACP setup leased a fresh Codex generation with a staged catalog each
iteration. Warm setup used one prepared generation. Both timed command
preparation, excluding staging, cleanup, installation and the subprocess.
Go allocation counts were 253 cold and 228 warm on both revisions. The sync
benchmarks used the repository's 32 MiB history fixture.

For paired runs, copy `internal/harness/codex/startup_benchmark_test.go` into
the baseline, remove its context import and resolver declaration there, and
replace `acpLaunchWithPlan(ctx, resolve, nativePlan)` with
`acpLaunchWithAdapter(ctx, adapter, nativePlan)`. Build each version of the Codex
and sync test binaries with `GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go test -c`.
On ARM64, set `AGENTPACK_LIB_HARNESS_CODEX` to the matching library and
`AGENTPACK_LIB_PM` to the official PM build. Use `GOMAXPROCS=2`, `-test.cpu=2`,
and `-test.run='^$'`. Run `-test.bench='^BenchmarkACPAdapterSetup$'` at
`60x`. Run `-test.bench='^BenchmarkMaterializationHome$'` and
`-test.bench='^BenchmarkCodexSetup$/^(cold|warm)$'` separately at `20x`.
