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
| `routing.rs`, `ephemeral.rs`, `wake.rs` | Registry by global, Session and event type; live-only event data and emitter; wake callbacks that survive a panic. |
| `unbounded_tests.rs` | In-source tests for unbounded-growth cases. |

## Rules

- Publish a durable event only after its store transaction commits, in commit order, once per transaction; a rolled-back or uncertain commit publishes nothing.
- Positions are 1-based within one feed instance and do not survive a restart; durable ordering belongs to the store sequence.
- Subscription registers atomically under the feed lock, so replay and live items leave no gap and no duplicate. A cursor older than retention, or a replay larger than the subscriber capacity, reports `Gap`; one beyond the watermark reports `Ahead`.
- A subscriber holds at most `SUBSCRIBER_CAPACITY` items; a slower one is removed and its `next()` reports `Overflow`. Publishing never blocks on a subscriber. Wake callbacks run outside the feed lock, and a panic is caught and logged.
- Ephemeral events (streaming fragments, `session.tool.progress`) never gain a durable position. Events with no v5 representation are skipped by wire subscribers.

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
