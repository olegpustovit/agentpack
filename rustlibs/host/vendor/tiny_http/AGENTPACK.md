# Agentpack patch

Source from the crates.io release of tiny_http 0.12.0
(archive SHA-256 `389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`).
The MIT and Apache 2.0 licenses are included. Upstream examples, benchmarks,
and integration tests are omitted. The manifest keeps only the HTTP dependencies
used by the host.

The change in `src/util/task_pool.rs` counts queued connections against sleeping
threads before deferring another connection. A notified thread still counts as
sleeping until it obtains the queue lock. Replace this copy when a registry
release contains the fix and the gateway burst fixture passes against it.

Run the scheduler regression from this directory with:

```sh
rustc --edition 2018 --test src/util/task_pool.rs -o /tmp/tiny-http-task-pool-test
/tmp/tiny-http-task-pool-test
```
