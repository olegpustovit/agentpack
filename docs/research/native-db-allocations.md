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
