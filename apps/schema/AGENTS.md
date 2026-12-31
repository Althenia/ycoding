# Schema guide

`ycoding-schema` holds the public domain shapes, branded IDs, the lossless string and JSON codec, and the durable event payloads that Store, Core, Runtime, Protocol consumers and clients share. It must never become a place for transport, persistence, clock or random access, or runtime logic.

## Owns

- Typed domain values with `DomainDecode` and `DomainEncode`, and the primitives under them: `LosslessString`, `JsonValue`, `JsonObject`, `JsonPath` and the `domain` helpers.
- Durable and live event definitions, their versions and the manifests that list them.
- Session, message, permission, guardrail, question, form, provider, model, usage, coordination, Dots, browser and interaction shapes.

It does not own wire messages or operation descriptors (`protocol/ycoding/v5`, built by `apps/protocol`), table layouts (`apps/store`), or behavior (`apps/core`).

## Layout

| Path | Responsibility |
| --- | --- |
| `src/lossless_string.rs`, `src/domain_json.rs` | UTF-16-exact strings and the JSON parser and serializer |
| `src/domain.rs` | `DomainDecode` and `DomainEncode`, `JsonPath`, path-aware decode errors, constrained scalar helpers |
| `src/atelier.rs`, `src/atelier/` | Bounded, display-only `ycoding-ui` composition from assistant Markdown: v1 `composition`, v2 records (`spec`), evaluation (`eval`) and the incremental compiler (`stream`) specified in [`specs/ycoding-ui.md`](../../specs/ycoding-ui.md); never tool evidence or executable actions |
| `src/schema.rs`, `src/money.rs` | Numeric, path and money brands |
| `src/identifier.rs`, `src/*_id.rs` | The shared ID generator and the branded Session, message, Project, Workspace and integration IDs |
| `src/event.rs` | Event envelope, definitions, `latest` and `durable_map` helpers |
| `src/recall.rs`, `src/feature_value.rs`, `src/usage_dashboard.rs` | [Recall receipts](../../docs/cue-retrieval.md#receipts-and-restore) and [prepared feature evidence](../../docs/runtime.md#features-and-learning). Preserve missing counters, separate component ranks from final order, and never store reference bodies. |
| `src/session_event.rs` | Session event inventories, including `durable_definitions` and `public_durable_definitions` |
| `src/event_manifest.rs`, `src/durable_event_manifest.rs` | Complete event type manifest and the versioned durable Session manifest |
| `src/meeting.rs` | Google Meet codes, participation modes, the default Join mode and lifecycle phases. |
| `src/session*.rs`, `src/session_message.rs` | Session, message, pending input, orchestration, review and scope shapes |
| `src/voice.rs` | Ephemeral conversational voice types shared by native clients and the runtime, including the validated voice selection and the versioned per-route voice catalog mirrored by `apps/shared/src/protocol/voice-catalog.json`; no durable events |
| `src/permission.rs`, `src/guardrail.rs`, `src/question.rs`, `src/form.rs` | Decision request and reply shapes |
| `tests/*.rs` | Typed round trips and contract checks; one Cargo target per file |
| `tests/fixtures/`, `tests/generate-*.ts` | Parity vectors and their Bun generators; `tests/fixtures/ui-v2/` is the hand-written `ycoding-ui` golden corpus (`<case>.md` input, `<case>.json` expected) shared with `apps/shared/test/atelier-v2.test.ts` |
| `examples/` | `public_durable_versions` prints the public durable version map; `event_fixture_contract` validates event JSON from stdin |

[`README.md`](./README.md) specifies the codec and the porting conventions in detail.

## Rules

- The crate depends on no workspace crate. `script/rust-workspace-check.py` fails if one appears.
- Decode and encode domain values through `DomainDecode` and `DomainEncode`. Never decode them through `serde_json::Value` or convert strings or keys lossily; text may contain unpaired surrogates. Use serde only for fixture envelopes.
- Keep constrained scalars private behind validated constructors so encoding cannot fail. Encode object fields in declaration order and omit absent keys.
- Share one owner-serialized `identifier::Generator`. The runtime supplies timestamps and random bytes; production code never uses test entropy.
- A durable event type carries a version. Changing a payload shape needs a new version, not an edit in place, and the version map in `apps/shared/src/protocol/public-durable-versions.json` must match `public_durable_definitions()`.
- A public payload change is a public-contract change. Update the matching message in `protocol/ycoding/v5`, the runtime conversion, the relevant page under `specs/` and the checked-in TypeScript bindings in the same change ([Boundaries](../../AGENTS.md#boundaries)).

## Changing it

1. Add or change a round-trip case first, in the nearest `tests/*.rs` file (for example `session_scope.rs`, `recall_events.rs`, `usage_accounting.rs`) or a new file, and watch it fail. A new top-level `tests/*.rs` file is its own Cargo test target.
2. Edit the module and its definition inventory (`session_event.rs`, `event_manifest.rs`, `durable_event_manifest.rs`).
3. For a public durable event, regenerate the version map with `cargo run --locked -p ycoding-schema --example public_durable_versions` and update `apps/shared/src/protocol/public-durable-versions.json`. The runtime test `session_log_events` checks that every public durable variant has a TypeScript encoder case.
4. Update the owning `protocol/ycoding/v5` message and its consumers, then the docs page that specifies the behavior.
5. Regenerate fixtures only through their generators and never edit them by hand. `bun apps/schema/tests/generate-domain-json.ts` is self-contained. For the durable golden, use the command below. Full Effect corpus generation with `tests/generate-domain-types.ts` still requires `packages/schema`, which this workspace does not contain.

## Regenerate the durable golden

From the repository root:

```sh
bun apps/schema/tests/generate-durable-golden.ts
```

The generator uses the ordered `eventManifests.durable` snapshot from the original `855267a` fixture, pinned in [`tests/fixtures/durable-event-manifest-legacy.json`](./tests/fixtures/durable-event-manifest-legacy.json). It applies the same durable golden logic as the full Effect generator, without importing Effect, `packages/schema`, or the Rust manifest under test. It updates only `eventManifests.durable` in `tests/fixtures/domain-support.json`; it does not regenerate the other support fields or `domain-types.json`. Pass one path to a canonical JSON copy of `domain-support.json` to regenerate that copy instead. A second run leaves identical output untouched.

## Checks

```sh
cargo test --locked -p ycoding-schema --test domain_json --test domain_types --test native_contracts
cargo test --locked -p ycoding-schema --test atelier
cargo test --locked -p ycoding-schema --test session_scope --test recall_events
cargo test --locked -p ycoding-runtime --test session_log_events
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-schema --all-targets -- -D warnings
```

Run `python3 script/rust-workspace-check.py` when dependencies or the test layout change.
