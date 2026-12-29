# Agentpack patch

Terminal WebSockets use Request::upgrade_split to send PTY output while a
reader waits for input. Request::upgrade_socket gives the caller TCP timeout
setters and shutdown for both halves. Upgrade requests, blob uploads and
selected streaming GET requests duplicate the socket. The buffered reader
retains any frame bytes read with the headers.

The gateway passes its route table's socket-capture predicate to
`Server::http_with_streams`. The client reader waits for those responses to
finish, keeping its read half open so the gateway can peek for disconnect
without consuming request bytes. Watched responses send `Connection: close`
because the watcher closes the socket on exit. On EOF the gateway cancels
its upstream HTTP client or wakes its local stream. Autocode’s gateway stream tests check that closing the browser stream
closes the idle worker request.
Run the duplex regression with `cargo t -p ap-host split_upgrade` in rustlibs.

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
