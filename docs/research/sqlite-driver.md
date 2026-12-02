# Pure-Go SQLite driver gate

R3 uses `ncruces/go-sqlite3 v0.38.2`. Its per-connection function and commit
and rollback hooks keep origin batch tokens scoped to one transaction. State
writers retain WAL, FULL synchronization, and their existing busy timeout.
An in-memory statement journal and a 16 MiB writer page cache reduce temporary
disk writes. The capture statements compare primary keys directly and use
one VALUES list for replicated fields. Migration 0060 regenerates those
triggers for stores already on schema 59.

## Write benchmarks

Run the production workloads on both R3 and the origin-log cgo baseline
(`58757507`) on the same host and filesystem. Set `CGO_ENABLED=1` for the
baseline.

```sh
CGO_ENABLED=0 go test -p 1 ./internal/state ./internal/network -run '^$' \
  -bench '^(BenchmarkInsertEvents|BenchmarkStreamedReply)$' -benchtime=3x -count=5
```

The insert benchmark writes 10,000 rows through one prepared statement and
commits. The worker benchmark persists 100 progressively coalesced replies,
including session progress writes and a durable commit on each flush. For a
comparison with the shipped CRR store, copy the two benchmark files from
`58757507` to an isolated copy of `b1c86450`, renaming that copied
`BenchmarkInsertEvents` to `BenchmarkInsertEventsEquivalent` to avoid the
older synthetic spike, and build using the original pinned cr-sqlite archive.

Five interleaved runs at three operations per run on Linux amd64
(i9-12900K, Go 1.27.3, one logical CPU):

| Driver and replication | 10,000 inserts | 100 reply flushes |
| --- | ---: | ---: |
| Shipped CRR (`b1c86450`) | 129.68 ms | 201.86 ms |
| cgo origin log (`58757507`) | 213.90 ms | 298.97 ms |
| ncruces origin log, tuned | 216.84 ms | 302.24 ms |
| R3 / cgo origin log | 1.01× | 1.01× |
| R3 / shipped CRR | 1.67× | 1.50× |

The driver swap passes the 1.5× gate against the cgo origin log. The combined
cutover still exceeds 1.5× for inserts against the shipped CRR store. The
reply-flush ratio is 1.497× in the interleaved run, close enough to warrant
another measurement on the release host. Earlier lower-load CRR measurements
were 106.29 ms and 150.98 ms, respectively.

Initial ncruces and modernc v1.64.0 runs with the original SQLite settings both
missed the write gate. Linux profiling found statement-journal writes in the
insert path. Moving those journals into memory and increasing the writer cache
reduced ncruces medians from 410/534 ms to 244/267 ms in the initial comparison.
Tuned modernc recorded 218/464 ms. The older wazero-backed ncruces v0.30.5
recorded 403/665 ms with the same cache and journal settings. These exploratory
runs had concurrent build activity and guide driver selection only.

## Combined cutover gate

The conversation event trigger writes its single log entry directly, avoiding
the generic multi-column iterator. Session and event rekey triggers compile
only for statements that can change their primary keys. Migration 0061
refreshes the triggers for schema-60 databases. The wire version is unchanged.

Using the same production workloads, compile the state and network benchmark
executables with `go test -c` in each worktree. Run the executables sequentially
with `-test.run '^$' -test.benchtime=3x`, filtering to the one equivalent benchmark
in each binary. Alternate CRR and the optimized candidate and run the original
candidate once per round. The five paired rounds used Go 1.27.3 on Linux amd64
(i9-12900K, CPU 2, `GOMAXPROCS=1`, ext4 temporary fixtures).

| Median | 10,000 inserts | 100 reply flushes |
| --- | ---: | ---: |
| Shipped CRR (`b1c86450`) | 119.18 ms | 166.79 ms |
| Original combined candidate (`364c4f30`) | 183.32 ms | 233.67 ms |
| Combined candidate with the capture change | 166.38 ms | 176.30 ms |
| Optimized / shipped CRR | 1.40× | 1.06× |

## Migration-copy gate

Use a standalone SQLite backup of the largest pre-cutover `state.db`.
The opt-in test copies it to a private temporary directory, opens that copy
through the production migration path, and requires `PRAGMA quick_check` to
return `ok`.

```sh
CGO_ENABLED=0 AGENTPACK_MIGRATION_SNAPSHOT=/path/to/standalone-backup.db \
  go test ./internal/state -run '^TestMigrationCopyQuickCheck$' -v -count=1
```

On Linux amd64, a 1,869,926,400-byte schema-58 backup migrated in 37.29 s and
passed quick_check in 10.65 s. Under concurrent fleet builds an earlier run
took 69.67 s and 80.29 s, respectively. First-start readiness must allow time
for the migration. The largest fleet host still needs a native migration-copy timing
before rollout. The test removes its copy at exit and leaves the input backup
intact.

The release workflow verifies WAL and a real origin-log exchange using the
release binary on Linux amd64/arm64, macOS amd64/arm64, and Windows amd64.
