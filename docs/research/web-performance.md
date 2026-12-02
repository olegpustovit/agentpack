# Gateway and web UI performance

Measured 2026-11-19 on the Linux x86_64 WSL2 development host (i9-12900K). The baseline came from the running gateway via `/proc`; the reproduction used a copy of the same `state.db` (42 MB plus 17 MB WAL) with tailnet sharing off, so no peer traffic is included.

## Results

| Metric | Before | After | Budget |
| --- | ---: | ---: | ---: |
| Idle gateway CPU (no browser, nothing streaming) | 82% of a core | 0.03% | < 1% |
| Idle gateway read I/O | 139 MB/s | 3 KB/s | < 1 MB/s |
| Prompt POST acknowledgement | 2,000 ms (timer) | when the prompt is logged | < 30 ms |
| Added latency per streamed batch | 0–400 ms per hop (poll) | ≤ 16 ms (coalesce) | < 30 ms |
| Worker idle wakeups | 20/s (50 ms flush ticker) | 0 | 0 when not streaming |
| Worker flush transactions while streaming | 20/s | ≤ 4/s | — |
| Browser refetches while a chat streams | 7 query families every 2 s | 0 (chat rows and per-flush session columns name no list) | 0 |
| Network requests before a cached list paints after reload | 6+ serial | 0 (IndexedDB) | 0 |
| Initial JS, gzip | 162.8 KB | 133.3 KB (zod removed, toasts lazy) | ≤ 120 KB (not met) |
| Repeat chat snapshot read, unchanged log | worker encode + gateway buffer + SHA-256 | 304 from the worker's sequence ETag | — |
| React Compiler bailouts | 7 functions | 0 (lint gate) | 0 |
| Event log tail read (`BenchmarkEventLogReadSinceTail`, 20k entries) | linear scan | 62 ns, 1 alloc | — |
| Full-log append with reader wakeup (`BenchmarkEventLogAppendWakesReaders`) | O(n) prepend + re-encode of a head growing to the budget | 1.7 µs, 11 allocs | — |

## Root causes

- **Idle CPU and I/O.** A CPU profile (`/api/debug/pprof/profile`, local CLI only) showed 86% of time in `registry.memoized`: one `crsql_changes` query per Library object, each a scan of every clock table, run twice every 10 s by the Library event topic. Stamps now come from one scan per database version, and the whole index is reused while `crsql_db_version()` holds. Repeated peer pull failures also recorded an error each retry; `issue_counts` is replicated, so each record was a replicated write that woke every cache. A failure is now recorded once until it changes.
- **Write-lock contention.** Every authenticated request updated `auth_sessions`; expiry now slides at most hourly. `state.Open` took 24 `BEGIN IMMEDIATE` locks for migration checks even on a current schema; it now reads the version first. The gateway's sessions and recent-folder reads use its open store.
- **Streaming.** The chat stream polled the event log every 400 ms; `EventLog.Changed()` now wakes readers on append. The worker's persistence loop sleeps until an append and batches for 250 ms. The coalesced oldest chunk is capped at 64 KB so a full log never re-encodes megabytes per token.
- **Browser.** A `state` event refetched seven query families; events now name the changed tables. The chat stream resumes with `since`, appends in O(1) and reduces incrementally (`reduceThread`). Off-screen thread items use `content-visibility: auto`.

## Startup budgets after these changes

Launch, staging and fingerprint code were not changed. Five runs each, medians:

| Benchmark | ARM64 reference host (oracle-vm) | x86_64 dev host | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.67 ms | 0.34 ms | 1 ms |
| `BenchmarkCodexSetup/cold` | 15.9 ms | 6.96 ms | 20 ms |
| `BenchmarkCodexSetup/warm` | 0.32 ms | 0.13 ms | 1 ms |

## Deployed gateways

Measured over 60 s after deploying, with live sessions and mesh peers: the development gateway reads 93 KB/s at 0.45% CPU (it was 1.6 MB/s until the Library cache keyed on the registry clock tables instead of the database-wide version, which every streamed flush moves). oracle-vm reads 55 KB/s at 0.43% CPU. The public gateway serves `/sw.js`; a fresh gateway driven in Chromium registered it, cached the shell and every first-paint asset, painted an offline reload in 45 ms and never served `/api/` from cache. `/api/debug/pprof/` answers 401 from the public URL. Against a real Claude agent through the development gateway, the prompt POST was acknowledged in 13 ms (it always took 2,000 ms), a second prompt sent while the agent worked was queued in 3 ms, and both replies arrived through the pushed stream.

## After the audit milestones (2026-11-20)

Same x86_64 development host and reproduction (copied `state.db` of 163 MB plus 17 MB WAL, sharing off, 60 s after a 15 s warm-up), with machine detail, worktrees, git state, notifications and Web Push merged:

| Metric | Result | Budget |
| --- | ---: | ---: |
| Idle gateway CPU | 0.05% | < 1% |
| Idle gateway read I/O | 5 KB/s | < 1 MB/s |
| `GET /api/machine`, first call (seven agent CLIs probed in parallel) | 463 ms | — |
| `GET /api/machine`, repeat (versions cached per binary path, size and mtime) | 0.7 ms | — |
| `GET /api/version/latest` (GitHub, then cached 15 min for display and updater) | 290 ms | — |
| `BenchmarkMaterializationHome` / `BenchmarkCodexSetup/cold` / `warm`, medians of three | 0.29 / 7.5 / 0.12 ms | 1 / 20 / 1 ms |

The push sender polls every 3 s only while a subscription exists; with none it does no work. Not re-measured on the ARM64 reference host.

## Idle gateway with and without a browser (2026-11-23)

Same x86_64 development host, a copy of the development `state.db` (562 MB: 510 sessions, 239k conversation events, upgraded from schema 44), sharing off, tailscale socket hidden, 60 s after a 15 s warm-up. The idle tab is one authenticated `GET /api/events` subscriber, which starts every event topic just as an open browser tab does.

| Metric | No browser | One idle tab | Budget |
| --- | ---: | ---: | ---: |
| Idle gateway CPU | 0.12–0.18% | 0.25–0.5% | < 1% |
| Idle gateway read I/O | 24–29 KB/s | 376–384 KB/s | < 1 MB/s |

Both are within budget, so the 2 s `state` topic stays a poll. Its query, `max(db_version)` over `crsql_db_versions`, reads one row per site; it was not visible in the profile. A 40 s CPU profile with the tab open had 100 ms of samples. The Library topic's 10 s `registry.dbVersion` and `ListPackages` took 40%, and `changedTables` took 30%. `changedTables` ran only because the reproduction's pulls fail while sharing is off, and each recorded failure is a replicated `issue_counts` write. Most of the tab's reads come from the 10 s Library and projects topics and the 30 s sessions digest. Moving them onto the `state` table-change signal is P2.5's next step if the budget tightens.

## Clock tables indexed on `db_version` (2026-11-23)

On the MacBook Air the gateway used 35–45% CPU. A 45 s profile put 75% in `ChangePage` (peer pulls of `/api/sync/changes`, 2,237 in 10 min, 144 ms each, almost all returning an empty page) and 10% in the `state` topic's `changedTables`. Both query `crsql_changes` by `db_version` alone, but cr-sqlite indexes its clock tables on `(site_id, db_version)`, so every query scanned all of `conversation_events__crsql_clock`. `state.Open` now adds a local `<table>_dbv` index on `db_version` to every clock table (`ensureVersionIndexes`); `TestClockTablesHaveVersionIndex` checks the plan, also after a `crsql-alter` migration. The index is not replicated and does not change `ReplicationVersion`.

Same x86_64 development host (i9-12900K), a copy of the development `state.db` (607 MB plus 17 MB WAL, db_version 232,622, 283,561 `conversation_events` clock rows), medians of 15 runs:

| Query | Before | After |
| --- | ---: | ---: |
| ChangePage, nothing new, exclude peer | 38.4 ms | 0.81 ms |
| ChangePage, last 50 versions, exclude self | 39.3 ms | 1.17 ms |
| `changedTables`, last 50 versions | 40.2 ms | 0.98 ms |

Building every missing index the first time took 285 ms; later opens pay one `sqlite_master` read (0.4 ms). The plan's earlier measurement on the same host (40.7 / 41.2 / 37.9 ms → 1.22 / 1.12 / 1.03 ms) agrees. The Air is about 3.6× slower on this query, so at 3.7 pulls/s its cost projects from about 53% to about 1.5% CPU. Not yet re-measured on the Air.

## Reproduce

```sh
go test ./internal/acp -run '^$' -bench 'EventLog' -benchmem -benchtime=20000x
cd ui && bun run lint   # includes scripts/check-compiler.ts
```

Idle gateway: copy `state.db` and `state.db-wal` to an empty `AGENTPACK_HOME`, run `ap gateway sharing off` and `ap gateway serve --listen 127.0.0.1:0` there, wait 15 s, then sample `rchar` in `/proc/<pid>/io` and `utime+stime` in `/proc/<pid>/stat` over 60 s. Profile with the local secret from `network/node.json`:

```sh
curl -H "Authorization: Bearer $SECRET" "http://$ADDRESS/api/debug/pprof/profile?seconds=30" -o cpu.pb.gz
go tool pprof -top -cum ap cpu.pb.gz
```

## Not done

- `synchronous=NORMAL` for `state.db`: it can lose the last commits on power loss, including replicated changes a peer already acknowledged.
- Merging adjacent token chunks into one stored row: it changes the log's seq contract with the UI and peers.
- Collapsing diffs in older turns: the thread's contract (`conversation.spec.ts`) keeps diffs and terminal output open on load; `content-visibility` already skips their layout and paint off screen.
- Rows carried inside events: the browser list is the mesh-wide `/api/sessions` view with each worker's live terminal state merged in, which the gateway event does not have. With per-table events, a list refetch happens only when a list column changed, and is one gzipped request. The IndexedDB sync feed (layer C) was conditional on A and B missing budget; the remaining miss is bundle size, which layer C would not fix.
- The 120 KB initial JS target: what remains is `react-dom` (~45 KB), TanStack Router (~25 KB), TanStack Query (~13 KB), `cn` class merging (~13 KB) and base-ui's button. `cn build` compiled tables were tried and came out larger (14.7 KB). Moving `cn` behind the root route would only hide it from the metric: the shell needs it for the same paint.

## Conversation checks after the 2026-11-21 changes

The Chromium and WebKit runs use a local production build and mocked gateway
responses. Across both engines, a 120-turn fixture opens on the latest reply
with fewer than 50 thread rows mounted. Scrolling to the top reveals the first
turn. A separate check holds the permission and archive responses and verifies
that the controls update before the gateway answers, then roll back on rejection.
The IndexedDB check verifies that the cache writes changed queries and excludes
the live chat.

```sh
cd ui
bun run build
bun run e2e --project=chromium --project=webkit -g 'long conversation starts|offline cache writes|failed permission answer|archive hides'
```

A separate switch benchmark opens a second 120-turn chat after the app and the
first chat have loaded. It measures from the link click to the first animation
frame where the final reply is inside the scroll viewport. Five isolated
browser contexts ran for each engine and revision on the Linux x86_64
development host. Chromium uses 4× CDP CPU throttling. WebKit runs at native
speed.

| Engine | Before (`f6e7f4b`) | After (`f6ee619`) | Mounted conversation paragraphs |
| --- | ---: | ---: | ---: |
| Chromium | 410 ms | 189 ms | 360 → 34 |
| WebKit | 147 ms | 76 ms | 360 → 34 |

Build both revisions with `bun run build` in their respective UI directories.
Start a Vite preview for each build on a separate localhost port, then run the
benchmark from the current UI directory.

```sh
bun run scripts/benchmark-conversation.ts http://127.0.0.1:4230 http://127.0.0.1:4231
```

The browser Performance timeline also retains the latest
`agentpack:chat-first-frame` and `agentpack:prompt-confirmed` measurements.
The first ends when the chat is ready for its next paint. The second ends when
the request ID appears in the conversation log. Both contain only timings.

The direct loopback UI also reports these two durations to
`/api/debug/timings`. A local CLI can read the latest values with the same
bearer used by `/api/debug/pprof/`. The values live in gateway memory and reset
when it restarts.

The stream smoke test warms the browser with one reply, then delivers 100
updates on the shared event stream over ten simulated client seconds.
Chromium recorded zero Long Tasks in three repeated runs with 4× CPU
throttling. The bundled WebKit does not expose Long Tasks. Its three runs
verify that the final streamed update renders.

```sh
cd ui
bun run e2e conversation.spec.ts --project=timing --project=webkit --no-deps --workers=1 --repeat-each=3 -g 'chat stream stays responsive'
```

## Agentpack v2 idle gateway on a schema-58 backup (2026-12-02)

Tested a disposable 1.87 GB backup with 1,214 sessions and 743,365 events on
Linux amd64. Sharing was off and the test gateway used a separate profile
and loopback listener. Measured `utime+stime` and `rchar` over 60 seconds
with no browser. The candidate runs used a local CPU profile during the
sample.

| Revision | Idle CPU | Logical reads |
| --- | ---: | ---: |
| Shipped CRR (`b1c86450`) | 0.400% | 4.672 MB/s |
| Combined (`364c4f30`), first sample | 0.517% | 1.312 MB/s |
| Combined (`364c4f30`), repeat | 0.400% | 1.245 MB/s |
| Trigger optimization (`636224f9`) | 0.400% | 1.266 MB/s |

All samples met the CPU budget. The candidate still exceeded the 1 MB/s
read budget. The profiles captured signed-out chat queries and SQLite
reader/schema initialization.

## Agentpack v2 sign-in recovery query (2026-12-02)

The candidate at `43368dfa` read 1.315 MB/s at 0.367% CPU over 60 seconds
with a 30-second local CPU profile. The profile attributed 50 of 120 ms of
CPU samples to `reloadSignedOutChats` and 60 ms to opening SQLite
connections. A separate `strace -f -e trace=pread64 -s 0 -yy` capture,
mapped from file offsets to tables with SQLite `dbstat`, attributed about
31.6 of 39 MB per steady 30-second window to `conversation_events` and its
primary-key index. Schema page reads accounted for about 0.8 MB per window.

SQLite used the primary-key index to walk backward through event bodies to
find the latest notice or reply, repeating the search for every usable
credential. With a warmed 2 MB SQLite page cache, the old query read about
6.2 MB per call. Seeking the latest notice and any newer reply via the
existing `conversation_events_kind` index read about 2.1 MB per call on the
same set of sessions. The gateway also limits each lookup to the credential's
harness and launcher alias before touching its events. A newer reply, tool
call or unrelated notice still retires a sign-in request. Other later events
and legacy auth notice formats retain their behavior.

Paired samples used two copies of the same migrated backup on the Linux amd64
development host (i9-12900K, Go 1.27.3). The schema-58 source had 1,217 sessions
and 747,484 conversation events. Migration preserved all event keys and
bodies and passed SQLite's quick check. Each process used a private profile,
loopback listener, sharing off and `GOMAXPROCS=4`. After a 30-second warm-up,
both ran for two back-to-back 60-second windows without a browser or profiler.
The measurements use `/proc` CPU ticks and logical read bytes.

| Sample | Baseline CPU | Fixed CPU | Baseline reads | Fixed reads |
| --- | ---: | ---: | ---: | ---: |
| 1 | 0.400% | 0.200% | 1.326 MB/s | 0.131 MB/s |
| 2 | 0.333% | 0.200% | 1.313 MB/s | 0.062 MB/s |
| Budget | < 1% | < 1% | < 1 MB/s | < 1 MB/s |

The loopback latency probe used the gateway prompt route and shared event
stream with a real worker HTTP handler and a deterministic ACP broker.
Over three runs of 30 measurements per revision, prompt acknowledgement
peaked at 4.76 ms before and 3.71 ms after. Worker log append to gateway SSE
delivery peaked at 17.04 ms before and 18.76 ms after. Both paths met the
30 ms budget. The probe used a synthetic chat and required no hosted model.

The change is confined to the gateway read query and its regression test.
The [ARM64 setup measurements](startup-performance.md#agentpack-v2-combined-launch-check-2026-12-02)
cover the existing launch code. A local amd64 check compared five alternating
100-iteration runs on tmpfs with the 32 MiB history fixture, a minimal
`PATH` and two pinned CPUs. Median materialization, cold and warm times
were 0.767 / 16.173 / 0.312 ms before and 0.894 / 15.871 / 0.263 ms after.
