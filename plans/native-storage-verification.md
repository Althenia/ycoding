# Native storage recovery and growth verification

Base `1d0bed484851409e54182b72575cd7a45367d88d` matched canonical `origin/main`. Production changes are in `8bf79faad7dcdcbf7ab67796dd15d94947f42de4`. The verification uses two isolated builds on Linux x86-64 with Rust 1.98.1, redb 4.3.0, default features, debug information disabled and incremental compilation disabled. All fixtures own their database, attachment roots and backups. The two variants used identical fixture code and ran sequentially. Times below are observations of this filesystem and build profile.

## Storage growth

Each mixed workload created a parent and two child sessions, then wrote 24 completed turns across them. It delivered streamed text in 24-byte chunks, committed 291 durable events, projected messages, recorded 24 retained provider requests and 24 latency samples, completed a compaction job, reconnected to all three session feeds four times and made 64 polls across two caught-up consumers. Both consumers advanced their own checkpoints. Each run reopened the store, deleted one synthetic child, ran the existing reclaim operation and called `session.list` through the native runtime over loopback MoQ. The retained parent transcript and backup were checked after deletion.

| Workload | Base primary bytes at completion | Patch primary bytes at completion | Base growth per operation | Patch growth per operation |
|---|---:|---:|---:|---:|
| 384 exact duplicate append submissions with a pinned reader | 16,846,848 | 1,056,768 | 41,120 | 0 |
| 160 committed message edits with four stable index memberships | 16,846,848 | 8,425,472 | 98,688 | 46,054 |
| 24 mixed turns, reconnect snapshots released | 2,445,312 | 1,830,912 | 76,288 | 50,688 |
| 24 mixed turns, recovery snapshot held | 78,123,008 | 39,063,552 | 3,229,525 | 1,602,048 |

Growth per operation is apparent primary growth divided by the workload count, rounded to whole bytes. Replay and edit runs began at 1,056,768 bytes. Mixed runs began at 614,400 bytes. For mixed turns the table reports the live file length before closing the store.

Both mixed variants retained 684,489 bytes of primary keys and encoded records, 162,893 bytes of secondary index entries and 5,544 bytes of catalog metadata. The largest record tables were `event` (215,825 bytes, 291 rows), `usage_cell_leaf` (141,192 bytes, 144 rows) and `session_message` (133,013 bytes, 49 rows). The verified backup occupied 1,339,392 additional bytes. Other regular store sidecars occupied 57 bytes. The 384 duplicate appends preserved all 48 original rows and the byte-identical 626,688-byte backup. Neither ephemeral deltas nor native reconnect page reads increased the file length.

| Mixed workload | Closed primary bytes | Free 4,096-byte pages after close | Bytes after child deletion and reclaim | Primary bytes reclaimed |
|---|---:|---:|---:|---:|
| Base, released | 2,445,312 | 229 | 1,413,120 | 1,032,192 |
| Base, held | 78,090,240 | 18,163 | 1,421,312 | 76,668,928 |
| Patch, released | 1,830,912 | 75 | 1,425,408 | 405,504 |
| Patch, held | 39,014,400 | 8,658 | 1,417,216 | 37,597,184 |

Reclaimed bytes include the explicitly requested fixture deletion and subsequent compaction. All four resulting files had zero free data pages. The backup stayed intact. Holding a recovery snapshot across writes retains copy-on-write page versions. Dropping the recovery handle releases that reader. The feed lane owns its lifetime across completion, cancellation and overflow. redb grows the file in steps. In an earlier repeat both variants with short-lived readers reached 2,445,312 bytes. The 78,123,008 to 39,063,552 byte result with a retained recovery reader repeated. Exact duplicate submissions and caught-up polls now abort an empty write transaction. A committed message edit verifies each stable index entry without rewriting its page.

A separate repeat measured the selected analytics directory after the native runtime served inventory and shut down. Its regular files occupied 5,517,312 bytes in all four cases. The base primary then occupied 2,834,432 bytes with released readers and 2,670,592 bytes with the held reader. The patch occupied 2,670,592 and 2,654,208 bytes respectively. Those post-restart figures include runtime housekeeping. The online store profile above measures the primary and verified backup separately from this derived analytics directory.

## Commit, projection and dispatch

| Observation | Base | Patch |
|---|---:|---:|
| Fresh journal commit and acknowledgment, p50 / p95 µs | 4,278 / 6,545 | 4,275 / 5,016 |
| Exact replay acknowledgment, p50 / p95 µs | 2,996 / 5,379 | 373 / 595 |
| Turn and dispatch, p50 / p95 µs, released | 55,058 / 73,191 | 56,581 / 111,518 |
| Feed observer callback, p50 / p95 µs, released | 21 / 246 | 19 / 222 |
| Four catch-up batches total, µs, released | 192,022 | 212,485 |
| 64 caught-up consumer polls total, µs, released | 153,886 | 34,914 |
| Requested Rust heap bytes, released | 127,758,858 | 112,457,765 |
| Rust allocations including reallocations, released | 1,276,782 | 1,157,564 |
| Turn and dispatch, p50 / p95 µs, held | 66,210 / 101,095 | 57,154 / 98,282 |
| Feed observer callback, p50 / p95 µs, held | 22 / 228 | 20 / 220 |
| Four catch-up batches total, µs, held | 213,368 | 230,392 |
| 64 caught-up consumer polls total, µs, held | 196,273 | 20,965 |
| Requested Rust heap bytes, held | 146,185,053 | 127,369,910 |
| Rust allocations including reallocations, held | 1,273,098 | 1,149,495 |

With a held reader, caught-up polling took about one ninth of the baseline time. The four nonempty projection batches took longer in this run, as did the p95 turn with released readers. These timings do not establish a general dispatch or projection throughput improvement.

The allocator counts requests by the Rust test process during the turn loop. It excludes the child runtime, direct native allocations and mapped pages. The observer probes bracket native committed-batch feed publication. The acknowledgment timer includes queueing, persistence and observer completion.

## Startup and compatibility

- All six new runtime regressions failed on the isolated baseline and passed on the patch. The old runtime initialized a fresh database beside an orphaned backup and failed to publish readiness with an interrupted pre-prune migration. It also accepted a migrated snapshot whose retained pre-upgrade copy differed in a valid Prepared Usage row. The owner, capacity and row-mismatch cases previously produced the same generic refusal.
- The interruption fixture exits a redb writer process while its write transaction is still open. It restarts through the native binary with the backup dirty before migration, with both primary and backup dirty after the migration commit, and once more cleanly. Each time the client lists the session over MoQ and the fixture verifies identity, worktree directory and branch, the stored attachment reference and contents, and the preserved original backup bytes.
- The negative fixtures retain differing rows and backup evidence, refuse an occupied database, and refuse an upgrade over the 64 GiB family budget using a sparse file. A damaged Prepared Usage histogram still allows session inventory and recovers its dashboard. Unsupported physical formats, insufficient filesystem headroom and corrupt geometry were exercised through the storage API.
- The 35 catalog-upgrade cases, 66 engine/backup/index/consumer cases, five native durable-feed replay cases and the focused commit, cursor, launcher and memory-shutdown-order regressions passed. The feed cases include concurrent publication, duplicate suppression, gaps, ahead cursors and fork-reserved holes. Consumer failures roll back their projection and checkpoint together. Backup verification precedes safe journal retirement.

## Reproduce

Run the commands from a checkout of this branch. For the baseline, prepare a separate worktree at the pinned SHA, then copy only the fixture and development-dependency files. Use independent Cargo target directories. The bootstrap and zero-growth assertions are expected to fail on the base. The mixed workload runs through completion on both versions.

```sh
base=1d0bed484851409e54182b72575cd7a45367d88d
git worktree add --detach ../yc-storage-base "$base"
git -C ../yc-storage-base restore --source=storage-startup-recovery --worktree -- \
  Cargo.lock apps/runtime/Cargo.toml apps/runtime/tests/launcher.rs \
  apps/runtime/tests/launcher/store_recovery.rs apps/runtime/tests/storage_growth.rs \
  apps/store/tests/replay_growth.rs
export CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
# Run in each checkout, using its own default target directory.
cargo test --locked -p ycoding-runtime --test launcher store_recovery:: -- --nocapture
cargo test --locked -p ycoding-store --test replay_growth -- --test-threads=1 --nocapture
cargo test --locked -p ycoding-runtime --test storage_growth -- --nocapture
cargo test --locked -p ycoding-store --test core_upgrade --test durable_store --test workspace_view \
  --test history_backup --test engine_indexes --test event_observers --test event_observer_failure \
  --test owned_submission --test storage_budget_recovery --test startup_store_errors
cargo test --locked -p ycoding-core --test event_feed durable_resume
cargo test --locked -p ycoding-runtime --test memory_diagnostics
cargo test --locked -p ycoding-runtime --test launcher startup_upgrades_recognized_native_catalogs
cargo test --locked -p ycoding-runtime --test launcher damaged_prepared_histogram_serves_session_inventory
cargo test --locked -p ycoding-runtime --test launcher unreadable_store_is_refused_with_a_sanitized_diagnostic
cargo test --locked -p ycoding-store --lib durable_commit_ack_failure_fences_queued_operations_without_replay
cargo test --locked -p ycoding-store --lib metadata_index_cursors_do_not_decode_records_or_weaken_decoded_reads
cargo test --locked -p ycoding-store --test usage_prepared_cells retired_usage_cursor_rebuilds_deleted_and_new_sources_without_false_readiness
```

The build used protoc 36.2 and ONNX Runtime 1.31.0. The environment supplied the official Linux ONNX Runtime dynamic library from its matching Python wheel because the default binary download was unavailable. The only added manifest entries are test dependencies on the already locked redb and workspace Store, for crash injection, page statistics and historical catalog fixtures.

The original incident remains unattributed. This lane exercised default Linux startup and local MoQ session inventory. The wider client and product-feature matrix remains for integration. These experiments used synthetic inputs and process termination. They did not exercise macOS or Windows file locking, hardware power loss, a physically full volume, a physically allocated 64 GiB database, remote clients, or the combined patches from other lanes. A retained reader can still cause substantial growth on real writes. Unknown formats, insufficient staging space or missing provenance require operator attention.
