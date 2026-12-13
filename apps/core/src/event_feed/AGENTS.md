# Event feed guide

`event_feed` is the in-process, ordered fan-out of committed durable Session events and live-only events to subscribers. It must never become a store of record, hold back a publisher or replay positions across a restart. Clients open Sessions through [snapshots and watermarks](../../../../docs/architecture.md#snapshots-watermarks-and-gaps); [Events](../../../../docs/architecture.md#events) specifies the event model.

## Owns

- `Feed::attach` (observes the store's committed events), `publish` and `emit` for ephemeral events.
- Position assignment, bounded retention, scope and type routing, resume with `Gap` and `Ahead` errors, bounded per-subscriber queues with `Overflow`, and wake delivery.

It does not own durable events or the snapshot protocol (`apps/store`, `apps/runtime`) and ranks or filters nothing for clients.

## Layout

| Path | Responsibility |
| --- | --- |
| `../event_feed.rs` | `Feed`, `Scope`, `Ephemeral`, `Payload`, `Subscriber`, retention and resume. |
| `weight.rs`, `budget.rs` | Exhaustive payload weights and shared Session/feed reservations. |
| `routing.rs`, `ephemeral.rs`, `wake.rs` | Registry by global, Session and event type; live-only event data and emitter; wake callbacks that survive a panic. |
| `unbounded_tests.rs` | In-source tests for unbounded-growth cases. |

## Rules

- Publish a durable event only after its store transaction commits, in commit order, once per transaction; a rolled-back or uncertain commit publishes nothing.
- Positions are 1-based within one feed instance and do not survive a restart; durable ordering belongs to the store sequence.
- Subscription registers atomically under the feed lock, so replay and live items leave no gap and no duplicate. A cursor older than retention, or a replay larger than the subscriber capacity, reports `Gap`; one beyond the watermark reports `Ahead`.
- Compute payload weight and streaming classification once. Enforce the byte limit even for the first item, preserving gap recovery for reliable subscribers.
- A subscriber holds at most `SUBSCRIBER_CAPACITY` items and 32 MiB of buffered payload bytes (the feed ring is likewise capped at `RETAINED_ITEMS` and 32 MiB); a slower subscriber is removed and its `next()` reports `Overflow`. `subscribe_with_watermark_lossy` drops streaming deltas under pressure to protect durable events; `subscribe_durable_only` delivers durable items only; `UsagePublisher` recovers from queue overflow via bounded batched `SessionTable` rescan instead of silent eviction. Publishing never blocks on a subscriber. Wake callbacks run on separate workers outside the feed lock, and a panic is caught and logged. In-flight reorder entries count against both queue bounds. Release the Store snapshot before returning a durable recovery handle.
- Ephemeral events (streaming fragments, `session.tool.progress`) are classified in `streaming()` and never gain a durable position. Events with no v5 representation are skipped by wire subscribers.

## Changing it

1. Add the failing case to `tests/event_feed.rs`; unit growth cases go in `unbounded_tests.rs`.
2. A change to what clients may subscribe to touches `protocol/ycoding/v5/events.proto`, `apps/schema` and the runtime `event.subscribe` handler; extend `apps/runtime/tests/events.rs` with it.
3. Update the core README [Event feed](../../README.md#event-feed) section.

## Checks

```sh
cargo test --locked -p ycoding-core --test event_feed
cargo test --locked -p ycoding-core --lib event_feed::
cargo test --locked -p ycoding-runtime --test events
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
