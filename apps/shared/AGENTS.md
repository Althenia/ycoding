# Shared TypeScript guide

`apps/shared` is the private `@ycoding-ai/remote` package: the browser's v5 protocol client, the sans-IO MoQ carrier and the TypeScript bindings generated from `protocol/ycoding/v5`. It must never become a second source of the contract, and it holds no Rust, runtime or UI code.

## Owns

- The browser-side wire client, relay operation allow-list and bounded payload codecs used by `apps/web` and `infra/cloudflare/src`.
- The TypeScript sans-IO connection machine and MoQ carrier that mirror `apps/protocol` and [`specs/moq-transport.md`](../../specs/moq-transport.md).
- Generated bindings, and the generator that writes them.
- Not here: operations, roles and message shapes (`protocol/ycoding/v5`), Rust bindings (`apps/protocol/build.rs`), durable event payloads (`apps/schema`) and any presentation (`apps/web`). Browser code imports no Rust crate ([boundaries](../../AGENTS.md#boundaries)).

## Layout

| Path | Responsibility |
| --- | --- |
| `package.json` | Exports `.`, `./transport`, `./wire`, `./atelier` and `./endpoint`; no scripts and no tsconfig, so consumers typecheck it |
| `src/remote/atelier.ts`, `src/remote/atelier/` | `AtelierSpec`, `AtelierEval` and `AtelierStream` mirror the Rust `ycoding-ui` v2 contract ([`specs/ycoding-ui.md`](../../specs/ycoding-ui.md)) and pass the shared corpus in `test/atelier-v2.test.ts`. Display-only composition decoder, tool-result mapping, arithmetic and evidence serialization matching the [Session contract](../../specs/session.md#connected-context); no rendering or dispatch |
| `src/remote/index.ts` | Public surface and `remoteOperations`, the closed set of operations the relay proxies |
| `src/remote/client.ts`, `wire.ts`, `transport.ts`, `endpoint.ts` | Connection creation, request and result codecs, transport adapters, relay endpoint paths |
| `src/remote/voice.ts`, `voice-channel.ts` | Browser voice stream API and the paired MoQ tracks owned by one established transport |
| `src/protocol/voice-catalog.json` | The browser copy of the versioned voice route catalog in `apps/schema/src/voice.rs`; `apps/schema/tests/voice_selection.rs` fails when the two differ |
| `src/remote/http.ts`, `binary.ts`, `asset.ts`, `moq-attachment.ts` | Bulk and asset transfer, binary payloads, MoQ attachment records |
| `src/remote/payloads.ts`, `quota.ts`, `provider-auth.ts`, `session-directory.ts`, `app-preview.ts`, `preview.ts` | Typed payload helpers and input validators |
| `src/protocol/v5/` | Operation and constraint readers, strict and lossless codecs (`validate.ts`), framing, `moq.ts` carrier, `connection/` state machine |
| `src/protocol/generated/v5/` | Generated: protobuf-es bindings, `contract.ts`, `operations.ts`, `events.ts`, `index.ts` |
| `src/client/generated/domain.ts` | Generated domain enum labels and union literals |
| `src/protocol/v5/generate.ts` | The generator for both generated trees |
| `src/protocol/public-durable-versions.json` | Public durable event versions read by `apps/web/src/remote/store.ts` and `apps/runtime/tests/session_log_events/expectations.ts` |
| `src/client/lifecycle.ts`, `src/protocol/provider-choices.ts` | Hand-written types and the built-in provider list |
| `test/` | Package tests. `atelier.test.ts` also compares the Web and Desktop design contracts for [R31](../../DESIGN.md#rules). Keep this check test-only; neither client imports the other's presentation code. |

## Rules

- Never edit a file under `src/protocol/generated/` or `src/client/generated/` by hand. Change `protocol/ycoding/v5/*.proto` and regenerate.
- The package depends only on `@bufbuild/protobuf` (and `@bufbuild/protoc-gen-es` for generation). Keep it free of DOM, Solid and Node-only imports so the Worker, the browser and Bun tests can all load it.
- The carrier and connection code are sans-IO: no sockets, timers or clock reads. Callers pass bytes in and monotonic milliseconds, then drain decisions. Keep the TypeScript machine behavior equal to `apps/protocol`'s `Connection` ([sans-IO API](../protocol/README.md#sans-io-connection-api), [`connection/README.md`](./src/protocol/v5/connection/README.md)).
- `src/remote/binary.ts` derives `remoteDescriptors` from the generated `REMOTE_CLIENT` role. `src/remote/client.ts` builds the binary payload codecs from those descriptors, not the `remoteOperations` array. For [Meeting review](../../specs/wire-operation-inventory.md#engineering-review), `prepareRemoteRequest` accepts an advertised workspace, not a Session scope or caller-supplied `query`. A `session_id` in the payload is not a scope grant. Adding a name never widens a role.
- A [Meeting preview](../../specs/wire-operation-inventory.md#meeting-media-previews) is part of one `MeetingChange`. Preserve `data` as `Uint8Array` and the local moment revision as an integer in the result. Do not expose the host’s MCP chunk protocol or convert bytes to JSON arrays.
- `coordination.continuity` is a machine-scoped read. Accept only the group ID and optional opaque `sinceRevision`, never a Session scope or an action. Check the real v5 codec with `bun test --cwd apps/shared ./test/coordination-continuity.test.ts`.
- Voice uses no RPC or Hello change. After Ready on `ycoding/v5/tracks`, `startVoice` subscribes to `voice/v1/<clientEpoch>/out` and accepts only its matching reverse `/in`. Exchange raw `VoicePacket` objects on subgroup 0 at priority 1 only after both subscriptions succeed. Bind the conversation on voice ready. Abort a pending start with its signal. Process interrupted status in playback order and send at most one cumulative device-played cursor for the current item, never the number of samples buffered. Bound queues, end the pair on faults or disconnect, and never log, store or replay audio. Use synthetic bytes in tests.
- Any change to a `.proto`, `remoteOperations` or a codec is a public-contract change: update the relevant `specs/` page and the generated bindings in the same change ([wire inventory](../../specs/wire-operation-inventory.md)).
- Follow the root TypeScript [style](../../AGENTS.md#style).

## Changing it

1. For a contract change, edit `protocol/ycoding/v5/*.proto`, then from the repository root build the protocol crate (`cargo build --locked -p ycoding-protocol`), run `bun apps/shared/src/protocol/v5/generate.ts` and `python3 -B protocol/ycoding/v5/testdata/generate.py` ([generation steps](../protocol/README.md)). The generator needs `protoc` (or `PROTOC`) and the installed `protoc-gen-es`.
2. Confirm Rust and TypeScript carry one digest: `CONTRACT_DIGEST` in `src/protocol/generated/v5/contract.ts` must equal the value `ycoding_protocol::CONTRACT_DIGEST` exposes.
3. For behavior in `src/remote` or `src/protocol/v5`, write the failing test first. A codec or request case goes in `test/` and imports from `../src/remote/wire`; a case that needs the Worker or relay goes in `infra/cloudflare/test/`, and a case that needs the browser store goes beside the consumer in `apps/web/src/remote/`.
4. To validate a fixture contract without touching the tree, run `bun apps/shared/src/protocol/v5/generate.ts --check-operations <fixture.proto>`; it writes only to a temporary directory.
5. Update `docs/architecture.md` for transport or ownership changes and `specs/moq-transport.md` for carrier changes.

## Checks

Run from the repository root:

```sh
bun test --cwd apps/shared ./test/session-prompt.test.ts ./test/atelier.test.ts
bun test --cwd apps/shared ./test/meeting.test.ts
bun test --cwd apps/shared ./test/connection-pacing.test.ts
bun test --cwd apps/shared ./test/voice.test.ts
bun test --cwd apps/web src/remote/wire.test.ts src/remote/endpoint.test.ts
bun test --cwd infra/cloudflare test/relay-moq.test.ts test/moq-attachment-wire.test.ts
cargo test --locked -p ycoding-protocol --test contract_digest
bun run lint
bun run typecheck
```

- `bun run typecheck` covers this package through the `@ycoding-ai/web` task, whose inputs include `apps/shared/**`; run `bun run check:cloudflare` as well when `infra/cloudflare` consumes the change.
- Run `python3 script/rust-workspace-check.py` only if the change also touches Rust crate dependencies or test layout.
