# Protocol crate guide

`ycoding-protocol` turns the `protocol/ycoding/v5` sources into the Rust bindings, the operation descriptor table and contract digest, and the sans-IO v5 `Connection` state machine. It must never open a socket, start a timer, authenticate a peer, or learn what an operation does.

## Owns

- Generated `v5` message types, `OPERATIONS`, `OPERATION_IDS_BY_ROLE`, `DOMAIN_OBLIGATIONS`, `PUBLIC_EVENTS`, `CONTRACT_DIGEST` and the `limits` constants.
- Strict and Remote-compatible wire decoding, lossless text, field-constraint validation and the typed `Domain` value (`domain_json.rs`).
- The `Connection` state machine: Hello and Ready, ledgers, per-track ledgers and priority+round-robin scheduling, credits, reservations, subscriptions, hydration, bulk and close codes.

It does not own the `.proto` sources (`protocol/ycoding/v5`, see its [guide](../../protocol/AGENTS.md)), the carrier (`apps/moq`), operation handlers (`apps/runtime`), or domain shapes (`apps/schema`).

## Layout

| Path | Responsibility |
| --- | --- |
| `build.rs` | Compiles every `protocol/ycoding/v5/*.proto`, writes the digest, role, obligation, event and limit tables plus compact binary `operations.bin`, `rules.bin` and `domain_metadata.bin` into `OUT_DIR` |
| `operation_generation.rs` | Reads and validates descriptors from the compiled descriptor set; codec-name collision gate |
| `src/lib.rs` | Includes the generated files and exports the public surface |
| `src/table_bin.rs` | Zero-copy binary reader for `rules.bin` and `domain_metadata.bin` |
| `src/validate.rs` | `decode_strict`, `decode_compatible`, `validate_binary`, generated limits, `WireError` |
| `src/field_constraints.rs`, `src/domain_json.rs` | Field constraint model; typed domain values and their wire codec |
| `src/contract_hash.rs` | The SHA-256 used for `CONTRACT_DIGEST` |
| `src/transcript.rs` | Reusable typed-message byte segmentation and SHA-256 revisions for conditional snapshots |
| `src/voice.rs` | Directional `VoicePacket` codec, envelope limits and redacted audio diagnostics |
| `src/asset.rs` | `Asset` and `AssetMetadata` for raw asset transfers |
| `src/connection/state.rs` | The `Connection` machine (`events.rs`, `ledger.rs`, `reservation.rs` hold its parts, `state/boundary.rs` its checks) |
| `tests/*.rs` | One Cargo target per file; wire vectors read `protocol/ycoding/v5/testdata` |

[`README.md`](./README.md) specifies descriptor generation, the connection API and the asset and relay rules.

## Rules

- The crate depends on `prost` only, plus `prost-build` at build time. `script/rust-workspace-check.py` fails if a workspace crate is added.
- Nothing generated is checked in on the Rust side. Change the `.proto` files or `build.rs`, never an `OUT_DIR` file.
- `build.rs` reads `CARGO_MANIFEST_DIR` at run time and prints `rerun-if-changed` paths relative to the crate, never compile-time or absolute checkout paths: worktrees that share one Cargo target directory reuse the same build-script unit, so a baked path would generate bindings from another checkout.
- The Rust `Connection` and the TypeScript one in `apps/shared/src/protocol/v5/connection` implement the same contract for native peers and for the browser and relay Worker. Change connection semantics in both, and keep `CONTRACT_DIGEST` in `apps/shared/src/protocol/generated/v5/contract.ts` equal to the Rust digest.
- The machine takes caller time in milliseconds and caller-measured byte reservations. Keep it free of clocks, sockets and allocation policy that a binding owns.
- Late `BulkStart` frames for cancelled requests are dropped and credited like `BulkPiece` and `BulkEnd` without closing the connection, and incoming `Ping` frames defer their `Pong` until tiny-ledger room frees instead of stalling heartbeat.
- A close category describes the peer's frames or the connection's own state. A binding never closes with `Malformed` for its own encoding, storage or conversion fault; it settles the request or ends the stream instead ([Connections and streams](../../AGENTS.md#connections-and-streams)).
- Pacing belongs to the machine: queued requests and credits leave within the peer's advertised rate and windows. A `Limit` close is the receiver's last defense, so a binding never sends around the queue.
- Revision-5 changes stay additive: keep operation IDs, names, field tags and types ([wire compatibility](../../specs/wire-operation-inventory.md#remote-v5-compatibility)). A change to the protocol is a public-contract change ([Boundaries](../../AGENTS.md#boundaries)).
- Preserve Meeting operations 7000–7012, the reserved `MeetingSnapshot` tags 19–20 and optional capture and transcript fields 21–25. [Media previews](../../specs/wire-operation-inventory.md#meeting-media-previews) use the typed result of `meeting.revise` (7012), not a new media channel. Keep the preview fields optional on request and change. Test presence, the inclusive 16 MiB data bound and local Location versus Remote workspace scope on both bindings.

## Changing it

1. Write the failing test first: a vector or round trip in the nearest `tests/wire_*.rs`, `connection_*.rs` or `domain_json.rs`, or a new `tests/<name>.rs` (each top-level file is a Cargo target).
2. Edit the `.proto` files for a contract change, or `src/` for machine behavior. Cargo regenerates the Rust tables on build.
3. For a contract change also regenerate the TypeScript bindings with `bun apps/shared/src/protocol/v5/generate.ts` and the handshake vectors with `python3 -B protocol/ycoding/v5/testdata/generate.py` (both need `protoc`, or `PROTOC`).
4. Update the runtime handler or conversion, `specs/wire-operation-inventory.md` when an operation is added, and the page that specifies the behavior.

## Checks

```sh
cargo test --locked -p ycoding-protocol --test contract_digest --test descriptor_goldens --test operation_generation --test wire_conformance
cargo test --locked -p ycoding-protocol --test frontend_boundary --test connection meeting_
cargo test --locked -p ycoding-protocol --test connection --test connection_budgets --test connection_ledger --test connection_reservation --test connection_boundary --test connection_tracks
cargo test --locked -p ycoding-runtime --test coverage_manifest
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-protocol --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change, and `bun test --cwd infra/cloudflare ./test/relay-core.test.ts` after a TypeScript connection change.
