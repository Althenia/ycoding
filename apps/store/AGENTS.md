# Store guide

`ycoding-store` is the persistence engine: a redb transaction and index layer with a single writer thread, the table declarations for every durable record, the upgrade path between catalogs, and the derived DuckDB analytics. It must never contain product decisions: Core decides what to write, keep or prune, and Store only makes each write atomic, ordered and recoverable.

## Owns

- The engine: `Store` (lifecycle owner, offline `Store::compact` via `redb::CompactionMode::Maximum`), `Client` (shared handle), `Write`, `Snapshot`, `Receipt`, budgets, `StorageMetrics` (`storage_metrics`, `active_snapshots`), `compression` (framed `flate2` raw deflate), and backup.
- `TableSpec`, `IndexDefinition`, `Catalog`, the ordered key codec (`tuple_key`) and the record codecs, with the compiled catalogs in `src/native/mod.rs` (`Core`, `Bootstrap`, `Meeting`).
- Typed operations per domain: sessions and events, projects, coordination, resources and key-value rows, model incidents, MCP events, usage cells, workspace views and Meeting.
- Upgrades between recognized catalog manifests and the DuckDB analytics engine (`src/analytics`, with C++ units compiled by `build.rs`).

It does not own the events' meaning (`apps/schema`), projection, retention eligibility or recovery policy (`apps/core`), or file paths and channel selection (`apps/runtime/src/launch.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/dispatch.rs` | Ordered per-observer mailboxes, lag notifications, callback isolation and the test drain fence. |
| `src/engine.rs` | Writer thread, priority interactive (`submit`) and background (`submit_background`) queues with 8:1 fairness, group-commit `Durability::Immediate` flushing (aborting `!dirty` transactions), `RwLock` database handle, fast `Observers` + `observe_shutdown`, snapshot limits, `Database::close()`, offline `Store::compact`, index maintenance |
| `src/compression.rs` | Transparent version-flagged (`0x80`) `flate2` raw-deflate framing (256 B to 8 MiB, larger records are stored raw so a growing message does not hold the writer; saves up to 128 MiB, inflates up to 1 GiB) for domain tables and `usage_cells` |
| `src/catalog.rs`, `src/key.rs`, `src/metadata.rs` | Table and index declarations, key codec, `storage_metadata` verification |
| `src/native/mod.rs` | `catalog(DatabaseKind)`: the exact table set of each database |
| `src/upgrade.rs`, `src/upgrade/` | Pinned predecessor manifests, backed-up catalog upgrades, row conversion, usage coverage checks and resumable sealing |
| `src/session/` | Event, Session, message, pending, task, context and instruction tables ([guide](./src/session/AGENTS.md)) |
| `src/project/`, `src/coordination/`, `src/resources/`, `src/model_incident/`, `src/mcp_events.rs`, `src/usage_cells.rs`, `src/workspace_view/` | Other domain tables and their operations |
| `src/meeting/` | The separate [`meetings.redb` catalog](./README.md#meeting-store), scoped evidence revisions, findings, checkpoints and erasure. Keep originals and external packages outside the delete cascade. |
| `src/analytics/` | Intent and delivery tables, monotonic `usage_fact` journal, `usage_fact_backfill`, `consumer_cursor`, DuckDB facts and reports, rebuild worker, bounded operational history |
| `src/backup.rs`, `src/budget.rs` | Pre-prune backup with its sidecar, storage budget admission |
| `src/bun_import.rs`, `src/bun_import/` | Copy of a Bun-edition SQLite database into an empty native store; the runtime launch path does not call it |
| `tests/` | One Cargo target per file, helpers in `tests/common` |

[`README.md`](./README.md) is the detailed contract for transactions, snapshots, index windows, key encoding and every table. Component placement is in [Architecture: Storage](../../docs/architecture.md#storage).

## Rules

- The only workspace dependency is `ycoding-schema`. Source files must not name browser-facing paths such as `apps/web/src`; `script/rust-workspace-check.py` checks both.
- Write only inside `Client::submit` closures, which are synchronous and `Send`. Keep network, filesystem, human waits and notifications out of them, and publish notifications from the receipt's result.
- Dropping a receipt cancels a queued operation only. After the writer claims it, the commit is settled regardless. Reconcile by stable domain identity; never replay a closure after `Error::CommitUncertain`.
- A failed typed operation latches rollback even when the closure catches it. Use `Write::reject` with `Error::Domain { kind, message }` constants for cross-record checks.
- The compiled catalog manifest is part of the file. Adding, removing or reindexing a table changes the manifest, so an existing file opens only through a pinned `Predecessor` in `upgrade.rs`. Open errors fail closed: never reset data, never fall back to memory. Keep every `Predecessor` match in `upgrade.rs` (`converter`, `backfills_origins`, `backup_path`) exhaustive with no wildcard `self` arms so new catalog versions cannot silently inherit legacy row converters.
- Key strings order by UTF-16 code units and keep lone surrogates. Do not compare IDs through `str` ordering where a tuple key is used.
- A grouped writer must not expose unflushed rows or hold the previous redb transaction beyond the flush. Test both ordinary and transcript reads at the flush boundary.
- Analytics is derived and rebuildable. Source of truth stays in the redb tables; source mutations append to `usage_fact` in the same write transaction, downstream consumers (`usage_cells`, `workspace_view`) advance durable positions in `consumer_cursor`, and `facts::retire_batch` retires entries only up to the minimum cursor across all registered consumers. Prepared presentations retain `last_good` across failed/pending refreshes (subject to privacy/deletion fences), separate protected `Standard` (40) from LRU `Custom` (32) entries, expose pure side-effect-free readers (`usage_data_latest`, `read_presentation`, `read_presentations_in`), and enforce deadlines on one persistent `Watchdog` thread. Close the analytics engine before the store.
- Projection observer notifications carry each durable transaction's process-local position and tracked primary keys; Usage notifications carry primary keys, and message and provider request notifications carry old and new logical Session/sequence or Session/request keys. A stable snapshot carries the final position of its durable write group. Never reuse a decoded projection across an unmatched position, bypass index consistency checks, or treat DuckDB operational samples as transcript storage.
- Release read `Snapshot`s promptly so redb (`5.0.1`) can reuse freed pages: never hold a `Snapshot` across delete sweeps, backup copies, DuckDB rebuild slices (`analytics/worker.rs` reads each rebuild page and each delivery batch in its own snapshot and releases it before the insert), or DuckDB IPC.
- Always abort clean (`!dirty`) write transactions (`transaction.abort()`): committing an empty transaction without `set_quick_repair(true)` deletes redb's `ALLOCATOR_STATE_TABLE` and forces a multi-minute full-DB `do_repair()` after an unclean exit. On shutdown, unwrap `Arc<Database>` to call `Database::close()` and warn if surviving snapshots prevent exclusive close.
- Never compact an open serving `Store`: `Database::compact` holds the database exclusively and stalls every read for its whole run. Physical space reclamation runs only offline on a closed file via `Store::compact` (`CompactionMode::Maximum`, `RepairSession::abort`), exposed through `ycoding-runtime compact` / `ycoding service compact`.
- Keep redb B-tree keys short and non-redundant (never double-escape `tuple_key` inside `KeyPart::Bytes` or embed bulky UTF-16 structs in keys; `usage_cells` v3 keys hash `Dimensions` to 32-byte SHA-256 after `session_id` and store raw bytes in `LeafTable`, automatically rebuilding legacy v2 rows in the background). Compress large values (`>= 256 B`) transparently through `compression::encode_framed` / `decode_framed` so existing uncompressed records remain readable without catalog breaks.
- Never hold `.storage-budget.lock` across multi-GiB file copies (`backup::verify` clones via `fclonefileat` on macOS or reserves length and streams outside the lock); stage `backup::copy` batches with `Durability::None` followed by one `Durability::Immediate` + `set_quick_repair(true)` commit; reclaim abandoned recovery stages immediately once `.storage-recovery.lock` and the whole-file redb lock prove no active recovery owns them.
- Analytics maintenance (`Handle::maintain`) uses `MAINTENANCE_DEADLINE` (60s) with bounded `MAINTENANCE_SLICE_BUDGET` (2.5s) copy slices while interactive reports keep `REPORT_DEADLINE` (5s). Keep each domain cascade in its single delete entry point (`project::delete`, `session::delete`) and prune expired terminal `external_invocation` rows via `session::cleanup`.
- Keep [Project work cleanup](./README.md#coordination-group-deletion) in `coordination::delete` so direct and Master-driven deletion remove the same group’s KV record and archive. Core owns work eligibility and verification.

## Changing it

1. Write the failing test first in the nearest `tests/*.rs` file (`session_tables.rs`, `resource_tables.rs`, `engine_indexes.rs`, `durable_store.rs`, `analytics.rs`), using `Store::disposable` unless the case needs a file.
2. Declare or edit the `TableSpec` in its domain module and list it in that module's `TABLES`. A table only enters a database through `native::catalog`.
3. For a changed catalog, add the predecessor to `upgrade.rs` and a case in `tests/core_upgrade.rs`, `session_origin_upgrade.rs` or `session_scope_upgrade.rs` that upgrades a populated store (including `session` and `session_task` rows), not only an empty initialized database. Raise the catalog version in `native::catalog`.
4. Update the typed operation, then the Core consumer, then [Architecture: Storage](../../docs/architecture.md#storage) and the README section for the table.

## Checks

```sh
cargo test --locked -p ycoding-store --test durable_store --test engine_indexes --test session_tables --test resource_tables --test core_upgrade
cargo test --locked -p ycoding-store --test meeting_store --test meeting_erasure
cargo test --locked -p ycoding-store --test analytics --test event_observers --test history_backup --test storage_budget_recovery --test hardening
cargo test --locked -p ycoding-runtime --test launcher
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-store --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change, and `bun run check:rust-notices` when Rust dependencies or bundled native code change.
