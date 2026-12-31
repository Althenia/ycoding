# Session tables guide

This folder declares the event log, the projected Session rows and the ledgers around them, with the typed operations on them. It must never decide what an event means or when a Session may run: Core's projector and runner own that, and this folder only keeps their writes atomic, ordered and replay-safe.

## Layout

| Path | Responsibility |
| --- | --- |
| `tables.rs` | The `TableSpec` records and indexes: sequences, events, Sessions, messages, pending inputs, receipts, todos, tasks, context revisions, instructions |
| `mod.rs` | `TABLES`, the list that `native::catalog` includes in the Core database |
| `operations.rs` | `append`, sequence reservation and claim, `admit` and `promote`, deletes, pruning, task and notification lookups |
| `shorten.rs` | Shortens event, message and pending-input records above the 128 MiB saving limit ([record limits](../../README.md#record-limits)) |
| `codec.rs` | Record codec (version 1/2 with transparent `compression` raw-deflate framing `version \| 0x80`) and `Document<T>` |
| `cleanup.rs` | Expired-Session pages, projection cleanup transactions, and bounded terminal `external_invocation` expiry (`delete_expired_external_invocations`) |
| `attachment.rs` | Maintain Session and digest references with embedded descriptors in the source transaction; verify the digest before reading bytes. |
| `prepared.rs` | Transactional skill winners, control rows, provider account references and request reset markers, replayed and verified on upgrade. |
| `captured.rs` | One key-value row per assistant message whose only captured tool is `write`, and the per-Session proof (event sequence and creation time) that these rows are complete |
| `collection.rs` | Ordered pending and todo pages prepared in the canonical transaction and replayed during catalog upgrade. |
| `transcript.rs` | Transactional prepared transcript rows, bodies and checkpoint restoration |
| `tool_result.rs` | Storage of a tool result without a second copy that can be rebuilt from its content |

## Rules

- `append` assigns each aggregate's next sequence and writes the event and its `event_sequence` row in one transaction. Sequences start at 0, and `latest_sequence` returns -1 for an aggregate with no events. A `Replay` carries the expected sequence and owner: an identical stored event returns `Replayed` and writes nothing, a different one at that sequence fails as `replay_diverged`, and an event from another owner is `Ignored`.
- Sequence numbers can skip. `reserve_sequence` raises the watermark for a forked Session, and retention deletes stored events. Readers key on `(aggregate_id, seq)`, never on position or count.
- `admit` inserts the pending row, returns the first admission for a repeated input ID, and rejects an ID used by another Session or kind; Core writes the admission receipt in the same transaction (`apps/core/src/session/pending.rs`). `promote` removes the pending row in the transaction that stores the message, and a pending compaction admission blocks promotion. Do not write either table directly.
- Child records point at their Session by cascading references; manifest blobs are shared and deleted only through `delete_manifest` after `manifest_references` is zero. Delete a Session only through `delete`.
- `cleanup_sessions` returns at most 200 Sessions per page in ascending `(time_updated, id)` order with a strict cutoff. Cleanup never mutates events, sequences, messages, Session rows, revisions or manifest blobs. Terminal `external_invocation` rows (`completed | failed | cancelled | outcome_unknown`) older than the cutoff are pruned in bounded `CLEANUP_ROWS` batches via `delete_expired_external_invocations`, leaving active (`admitted | dispatched`) rows untouched.
- A stored schema-valued column keeps its complete JSON through `Document<T>`. Do not replace it with a filtered projection.
- Rebuild generated attachment references from completed local `image_gen` receipts, including successful children of a failed `execute`. On Session removal, replace video jobs with retirement markers in the purge transaction. Core removes the files.
- A new or changed table is a catalog change: follow the predecessor steps in the [Store guide](../../AGENTS.md#changing-it).

## Changing it

1. Add the failing case to `apps/store/tests/session_tables.rs` (tables, indexes, references, pruning, cleanup) or `session_scope_upgrade.rs` and `session_origin_upgrade.rs` (stored-data upgrades).
2. Edit `tables.rs` and `operations.rs`, and add new tables to `TABLES`.
3. Update the Core consumer under `apps/core/src/session`, then the Session-core section of [`README.md`](../../README.md) and [Architecture: Storage](../../../../docs/architecture.md#storage).

## Checks

```sh
cargo test --locked -p ycoding-store --test session_tables --test session_scope_upgrade --test session_origin_upgrade --test core_upgrade
cargo test --locked -p ycoding-core --test session_ingress
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-store --all-targets -- -D warnings
```
