# Protocol sources guide

`protocol/` holds the protobuf contracts: the v5 application protocol between YCoding peers and the revision-6 process-extension protocol. It must never carry behavior or generated output; it is the single source that Rust and TypeScript bindings are built from.

## Owns

| Path | Contract | Consumed by |
| --- | --- | --- |
| `ycoding/v5/*.proto` | Frames, handshake, limits, roles, scopes, operations, typed payloads and public events | `apps/protocol/build.rs` (Rust), `apps/shared/src/protocol/v5/generate.ts` (TypeScript) |
| `ycoding/v5/testdata/` | `generate.py` and `manifest.tsv`, the byte vectors for conformance tests | `apps/protocol/tests` (`wire_conformance`, `descriptor_goldens`, `wire_public_events`) |
| `ycoding/extension/v6/extension.proto` | The framed protocol between the runtime and a process extension | `apps/core/build.rs` |

The v5 files are one contract. They share the package `ycoding.v5` and `syntax = "proto2"`.

## Layout of `ycoding/v5`

| File | Content |
| --- | --- |
| `foundation.proto` | `WireLimit` constants (revision, frame and handshake bounds), `LosslessString`, the `Hello`, `Ready` and `Frame` messages and `PeerRole` |
| `operations.proto` | The custom options: `operation`, `operation_range`, `constraints`, `domain_label`, `domain_literal` |
| `shared.proto` | Messages used by several groups, such as Location, model reference and permission rule shapes |
| `resources.proto`, `platform.proto`, `session.proto`, `connector.proto`, `coordination.proto`, `native_mcp.proto`, `index.proto`, `meeting.proto` | One service per operation group; each declares its inclusive `operation_range` |
| `voice.proto` | Typed, transient media and control objects for [paired MoQ tracks](../specs/moq-transport.md#conversational-voice) |
| `events.proto` | Public event payload messages |

## Rules

- Declare one service per group and one RPC per operation. Every RPC carries `(ycoding.v5.operation)` with an ID inside the file's `operation_range`, a diagnostic name, typed errors, roles, scope, mutation, settlement, paging, streaming and sensitivity. Generation rejects duplicate IDs or names, missing annotations and gRPC streaming ([descriptor rules](../apps/protocol/README.md)).
- Roles decide who may call an operation. The runtime dispatches a remote request only for an operation whose descriptor lists both `RELAY` and `REMOTE_CLIENT`, so adding those roles exposes the operation through the relay. Review that as a change of remote authority.
- For [Meeting](../specs/wire-operation-inventory.md#meeting-participant), preserve the `WORKSPACE`-only overrides for both remote roles. The default `LOCATION` scope is local.
- Within revision 5, changes are additive: keep operation IDs, names, field tags, field types and cardinality, and enum and oneof values. Append enum ordinals; never renumber. Do not add a required field to an existing message ([wire compatibility](../specs/wire-operation-inventory.md#remote-v5-compatibility)).
- Annotate bounds with `(ycoding.v5.constraints)`. `domain_obligations` is metadata only; the domain converter in `apps/schema` or the runtime enforces it.
- Any byte change in `ycoding/v5/*.proto` changes `CONTRACT_DIGEST`. Peers log a digest mismatch and keep the connection, but the checked-in vectors and TypeScript bindings must be regenerated in the same change.
- Never edit `apps/shared/src/protocol/generated/` or `OUT_DIR` by hand.

## Changing it

1. Add a failing vector or round trip first: `apps/protocol/tests` for wire shape, or the handler test in `apps/runtime/tests` for behavior.
2. Edit the `.proto` file. Use the next free ID in the group's range for a new operation.
3. Run the Rust build, then regenerate the TypeScript bindings and vectors from the repository root:

   ```sh
   bun apps/shared/src/protocol/v5/generate.ts
   python3 -B protocol/ycoding/v5/testdata/generate.py
   ```

   Both need `protoc` (or `PROTOC`). Commit `apps/shared/src/protocol/generated/v5`, `apps/shared/src/client/generated/domain.ts` and `testdata/manifest.tsv` with the change.
4. Register the handler in `apps/runtime` (`dispatcher.handle`), update `specs/wire-operation-inventory.md` and the allocation tables that `apps/runtime/tests/coverage_manifest.rs` reads, and update the page under `docs/` or `specs/` that specifies the behavior.
5. For `extension/v6`, change `apps/core/src/extension` with the proto and run the extension tests in `apps/core/tests` (`extension_contract`, `extension_mcp`).

## Checks

```sh
cargo test --locked -p ycoding-protocol --test contract_digest --test descriptor_goldens --test operation_generation --test wire_conformance --test wire_public_events
cargo test --locked -p ycoding-runtime --test coverage_manifest
cargo test --locked -p ycoding-moq --test carrier
bun test --cwd infra/cloudflare ./test/relay-core.test.ts ./test/relay-version.test.ts
cargo fmt --all -- --check
```

`bun apps/shared/src/protocol/v5/generate.ts --check-operations <fixture.proto>` validates a fixture against the operation rules without writing outputs.
