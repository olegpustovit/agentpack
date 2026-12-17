# Native DB allocation qualification

Measured on Linux x86-64 on December 14, 2026 with Rust 1.99.1 and the pinned SQLite 3.54.1 build. The test warms each operation once before sampling it through the public Rust ABI. The fixture uses the production origin-log schema in an in-memory database. “Cached” means reusing an existing prepared statement on the same connection. Reusing an empty slot still prepares SQL in SQLite.

| Warm sample | Rust requests / bytes | SQLite added peak live bytes | SQLite net live bytes |
| --- | ---: | ---: | ---: |
| Generic SQL execution, no result buffer | 0 / 0 | 0 | 0 |
| Generic prepare and finalize, reused slot | 4 / 73 | 0 | 0 |
| Cached SELECT bind and reset, no row output | 0 / 0 | 0 | 0 |
| Cached one-integer SELECT bind, step, done and reset | 3 / 38 | 0 | 0 |
| Typed origin batch read (17), prepare through finalize, one row | 13 / 1,010 | 7,264 | 0 |
| Typed apply HLC merge (25), prepare through finalize | 2 / 28 | 0 | 0 |
| Cached typed log append (21), 4 KiB text body | 1 / 16 | 12,624 | +4,368 |
| Generic exec with row ID and changes result | 1 / 16 | 0 | 0 |

Before reserving known result sizes, generic exec used 2 requests / 24 bytes and typed HLC merge used 5 requests / 60 bytes. The fixed-size write result now uses one 16-byte buffer. A zero-column prepared statement returns its 12-byte header with one allocation. The driver still receives the same result bytes.

The Rust probe records requests and requested bytes on the calling thread, including resize requests. It is compiled only into the Rust test binary. The release library uses the default Rust allocator and drops the former DB allocation-counter export, which had no repository callers. SQLite is measured separately using the library's live heap high-water counter, reset before each sample. That counter measures neither cumulative traffic nor use of preallocated lookaside slots. A zero increase means peak live bytes did not exceed the starting footprint.

The warm zero-allocation target holds for the selected no-output cases. Typed results still allocate for metadata and encoded rows under the owned-buffer ABI, so these results do not meet the plan's zero-allocation target for every operation. This sample covers representative ABI paths. It excludes Go-side allocations, disk-backed SQLite, migration and capture allocation profiles, large result pages, and other host platforms.

## Reproduction

	cd rustlibs
	cargo test --locked -p ap_db warm_statement_and_replication_allocations -- --nocapture
	cargo t -p ap_db

All three DB cases passed the existing 5-second per-case runner deadline. The slowest observed runner time was 5.322 ms, including process startup and runner polling.

## December 17, 2026 follow-up

Measured on December 17, 2026 with Rust 1.99.1 and Go 1.27.3. The
integration base was `5917124b`. The ABI 1.18 allocation baseline came from
`9876e4b2`. See the [state store implementation record](state-store.md)
for the earlier allocation and WSL2 measurements.

### Rust and SQLite allocations

DB ABI 1.19 advertises `ap_db_call_borrowed`. Go copies the returned bytes
before the next call on that connection. Each SQLite handle reuses its
result capacity and statement slots. Typed field writes reuse the SQL
schema across pages. A schema cookie change, raw SQL that can change the
schema, or a rollback that can restore an older cookie invalidates it.
The original ABI entry point still returns caller-owned buffers.

The allocation fixture warms the same operation before asserting zero Rust
calls and bytes with `ap_mem`. It covers generic SQL and statement lifecycle,
every typed statement prepare, mutation and replication operations, schema
scripts and bootstrap, and standalone conflict and session-owner decisions.
Representative release-profile counts on the Mac follow. SQLite counts come
from its own allocator. Byte counts are requested bytes.

| Warm operation | Rust ABI 1.18 calls / bytes | Rust ABI 1.19 calls / bytes | SQLite ABI 1.19 calls / bytes |
| --- | ---: | ---: | ---: |
| Empty-origin probe prepare through finalize (58) | 2 / 155 | 0 / 0 | 0 / 0 |
| One-row origin batch read (17) | 8 / 762 | 0 / 0 | 22 / 8,672 |
| Cached integer statement row lifecycle (5–7) | 1 / 14 | 0 / 0 | 0 / 0 |
| HLC merge (25) | 2 / 28 | 0 / 0 | 0 / 0 |
| Stored field conflict (49) | 1 / 1 | 0 / 0 | 4 / 4,256 |
| Stored Crew owner proof (51) | 1 / 1 | 0 / 0 | 2 / 4,080 |
| Typed event upsert (40) | 1 / 1 | 0 / 0 | 874 / 345,312 |
| Archive journal duplicate check (47) | 1 / 16 | 0 / 0 | 526 / 161,784 |
| Typed field plus later page finalize and commit (45/48/44/45) | unmeasured | 0 / 0 | 1,738 / 265,632 |

The named connection-creation exception caps the `:memory:` fixture at two
Rust allocations and 185 bytes (handle and C path). It measured 62 SQLite
allocations and 59,568 bytes. Cold table-schema reads, larger result
high-water marks, and error construction can allocate. The gate covers
successful warm calls through the borrowed-result ABI.

The DB crate disables optimization in the development profile to shorten
clean SQLite compilation. Release optimization is unchanged. The clean
DB-only debug build finished in 7.69 s with an empty target directory, and
warm `cargo check -p ap_db` took 0.06 s. All seven debug and release Rust
cases passed. The slowest case in the final bounded debug run was 0.942 s.

```sh
(cd rustlibs && cargo check -p ap_db && cargo t -p ap_db)
(cd rustlibs && cargo test --locked -p ap_db --release -- --test-threads=1 --nocapture)
```

### WAL on the Mac and WSL2

`BenchmarkEmptyOriginWAL` advances a remote origin with an empty
`ApplyLog` page per transaction. Each run verifies WAL, FULL synchronization
and the 1,000-page autocheckpoint setting on the writer and checks the final
cursor. Each cell below is the median of seven per-run nearest-rank
percentiles after 48 warmups and 512 timed commits per run. Go uses the Go
SQLite driver. Go apply uses Go apply and capture on the native SQLite
driver. Rust uses the native driver and default native apply and capture.

| Host and artifact | Mode | p50 (ms) | p95 (ms) | p99 (ms) |
| --- | --- | ---: | ---: | ---: |
| Mac M1, internal APFS SSD, ABI 1.18 debug | Go | 0.1606 | 0.3306 | 1.651 |
| Mac M1, internal APFS SSD, ABI 1.18 debug | Go apply | 0.1727 | 0.2922 | 1.331 |
| Mac M1, internal APFS SSD, ABI 1.18 debug | Rust | 0.1545 | 0.1990 | 0.2791 |
| Mac M1, internal APFS SSD, ABI 1.19 release | Go | 0.1570 | 0.2331 | 0.6294 |
| Mac M1, internal APFS SSD, ABI 1.19 release | Go apply | 0.1573 | 0.2635 | 0.6947 |
| Mac M1, internal APFS SSD, ABI 1.19 release | Rust | 0.1554 | 0.2751 | 0.6538 |
| WSL2 amd64, ext4, ABI 1.18 debug | Go apply | 1.096 | 1.277 | 1.493 |
| WSL2 amd64, ext4, ABI 1.18 debug | Rust | 1.092 | 1.267 | 1.431 |
| WSL2 amd64, ext4, ABI 1.19 debug | Go | 1.071 | 1.248 | 1.375 |
| WSL2 amd64, ext4, ABI 1.19 debug | Go apply | 1.104 | 1.265 | 1.440 |
| WSL2 amd64, ext4, ABI 1.19 debug | Rust | 1.097 | 1.272 | 1.434 |

The previous WSL2 result had p99 values of 8.239 ms for Go apply and
11.523 ms for native apply on the same driver. Its median paired delta
favored native by 0.314 ms. The WSL2 reruns alternated the order on ext4
and verified the loaded libraries. The paired median p99 delta for native
vs Go apply was −0.062 ms with ABI 1.18 and +0.018 ms with ABI 1.19.
Neither run reproduced the earlier multi-millisecond increase. The source
of the earlier tail variation remains unverified.
The shared Mac release run also kept the modes close. Its native p99 was
0.0244 ms higher than the Go driver and 0.0409 ms lower than Go apply on
the native driver. Native apply and capture remain enabled by default when
the loaded library advertises the complete typed replication capability set.
WAL settings were preserved.

Reproduce the Mac release measurement from the checkout on the volume under
test. On Linux, substitute `libap_db.so`. The temporary directory must live
on the intended volume (WSL2 `/tmp` may be tmpfs).

```sh
(cd rustlibs && cargo build --locked -p ap_db --release)
CGO_ENABLED=0 go test -c -o rustlibs/target/state-wal.test ./internal/state
mkdir -p "$PWD/rustlibs/target/wal-tmp"
export TMPDIR="$PWD/rustlibs/target/wal-tmp"
export AGENTPACK_LIB_DB="$PWD/rustlibs/target/release/libap_db.dylib"
for pair in 1 2 3 4 5 6 7; do
    case $pair in
        1|3|5|7) order='Go GoApply Rust';;
        *) order='Rust GoApply Go';;
    esac
    for backend in $order; do
        ./rustlibs/target/state-wal.test -test.run '^$' \
            -test.bench "^BenchmarkEmptyOriginWAL$/$backend$" \
            -test.benchtime 512x -test.cpu 2
    done
done
```

### Vault and gateway test ownership

The ABI 1.16 fixture at `7e5dedc2` passed 30 isolated Mac runs and 60
Linux amd64 WSL2 runs against ext4 under two CPU-load processes. The WSL2
runs used `-test.count=30 -test.cpu=1,4` and the `TestStatePoolsUseSelectedBackend`
check independently confirmed the exact library loaded. The original
error was unavailable. The test now retries up to three times when another
listener takes the fixture's ephemeral port between closing the probe
listener and binding the production listener.

Five cases now exercise the worker persistence API from
`internal/network/conversation_store_test.go`. The DB qualification pipeline
runs them in the native and forced-Go lanes.

- `TestUsageReplayedEventCountsOnce`
- `TestUsageCostResetCountsTheNewTotal`
- `TestUsageWithoutReportedCostStaysUnknown`
- `TestUsageCostAfterWorkerRestartCountsTheNewProcessInFull`
- `TestOpenWorkerFollowsStableNodeBinding`

The gateway suite covers HTTP, Vault, mesh replication, authorization,
archive orchestration and worker lifecycle. The host smoke covers four
named integration cases. Its forced-Go median was 5.245 s warm (5.61,
4.44, 5.24 and 5.25 s) and the first, build-cold run took 106.40 s under
shared load. With the release dylib, the median was 7.31 s (7.31, 4.55 and
12.08 s). The full gateway suite and full Go tests have a separate
qualification budget.

The debug two-backend qualification passed all ten packages in both lanes
in 348.30 s wall time under shared load. Gateway package time was 185.734 s
native and 149.744 s forced Go. The five moved cases totaled 1.11 s native
and 1.49 s forced Go within their worker package. The Vault case passed in
0.52 s and 0.88 s respectively.

The full rerun with the ABI 1.19 release dylib passed all ten packages in
both lanes in 443.05 s wall time under shared load. Gateway package time
was 263.838 s native and 164.762 s forced Go. The Vault case passed in
0.48 s and 1.19 s respectively. The release artifact SHA-256 was
`5a0a9ead3561211e52f924fd17ed4a1f4daabeaba07d34de9570367d6b89d8bc`.

```sh
AGENTPACK_IMPL_DB=go GOMAXPROCS=2 /usr/bin/time -p make host-smoke
mkdir -p rustlibs/target/db-qualification
./scripts/check-db-backends.sh "$PWD/rustlibs/target/db-qualification"
mkdir -p rustlibs/target/db-qualification-release-final
./scripts/check-db-backends.sh "$PWD/rustlibs/target/db-qualification-release-final" \
    "$PWD/rustlibs/target/release/libap_db.dylib"
```

### ABI 1.19 allocation gate and test ownership after the dev2 merge

The merge of dev2 at `9cb5ef14` keeps both DB call interfaces. Owned
results reuse a calling-thread buffer after free. Borrowed results reuse
per-handle storage and remain valid until the next call or close. The Rust
capability test checks all 30 capability bits and all 58 numbered operations.
It checks both call interfaces and measures Rust allocations separately from
SQLite's heap. The only Rust allowance is creation of a fresh handle, measured
at one allocation and 176 bytes after the path buffer is warm.

On the Apple M1 Mac mini with Rust 1.99.1, all eight `cargo t -p ap_db`
tests passed. `scripts/rust-budgets.sh` passed for every crate. The DB clean
and warm medians were 3.867 s and 0.117 s across three trials. The Mac DB
artifact passed the SHA-256 pin and ABI smoke with capability mask `0x3fffffff`.

The default gateway test inventory went from 644 to 632. The DB qualification
lane enables `db_qualification` for six archive persistence and replay
fixtures, two changed-table cases, and two limits persistence cases. Those
fixtures call private gateway entry points. The usage pruning and ACP owner
row tests now live with the state and worker persistence code. Existing HLC
and migration fixtures already run in `internal/state`. Gateway transport,
handler and lifecycle fixtures continue to exercise their original entry points.

The full DB qualification passed all ten packages on each backend in 381.93 s
wall time. All 12 relocated tests passed in both lanes, totaling 2.55 s native
and 2.97 s forced Go. The native lane also passed archive queue replay in both
backend switch directions. The Vault fixture took 0.51 s native and 1.50 s
forced Go.

The host runs used Go 1.27.3, the same Mac, the shared heavy lock, and the
normal build cache with test-result caching disabled. The first after run
finished in 275.27 s and failed the sync temporary-directory cleanup fixture.
That fixture passed three isolated reruns and the complete retry passed.

| Host check | Before `dd1c0c59` | After `22129d7f` |
| --- | ---: | ---: |
| `go test -count=1 ./...` wall time, passing runs | 260.11 s | 310.31 s |
| Gateway package within those runs | 189.221 s | 247.469 s |
| `make host-smoke`, forced Go / native debug DB | | 6.39 s / 6.40 s |
| `make ci`, forced Go | | 21.83 s |

The host smoke meets the 8 s target. The unrestricted Go suite remains above
that target. Host `make ci` runs format, vet, smoke, and build. The separate
`make ci-full` target retains the race suite.

~~~sh
AGENTPACK_IMPL_DB=go AGENTPACK_LIB_DB= CGO_ENABLED=0 GOMAXPROCS=2 \
    /usr/bin/time -p go test -count=1 ./...
AGENTPACK_IMPL_DB=go AGENTPACK_LIB_DB= CGO_ENABLED=0 GOMAXPROCS=2 \
    /usr/bin/time -p make ci
GOMAXPROCS=2 ./scripts/check-db-backends.sh "$PWD/rustlibs/target/db-qualification-postmerge"
~~~
