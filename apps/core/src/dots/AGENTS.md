# Dots guide

`dots` is Core's native Dots host: the pinned connection state, authenticated Channels, enrollment, access preference, Dot conversation service and decision bridge between ChatGPT's Dots and local root Sessions. It must never let a remote turn, a Session creation or prompt text enable access or settle a request outside its recorded authority. The gates are in the [root guide](../../../../AGENTS.md#boundaries) and [specs/dots-native-connector.md](../../../../specs/dots-native-connector.md).

## Owns

- `native`: the private `Host` and its Channels, pinned to one OpenAI OAuth profile (credential, account, account generation, access revision), lifecycle, executor scope and authorization.
- `access`: the backend-wide preference (`dots.native-access`, Off at revision 0 when absent). `enrollment`: native enrollment and refresh, saved identity and label rules.
- `conversation`: the Dot conversation service over the Dot REST API and the durable host connection. `decisions`, `authority`, `projection`: typed decision settlement, native admission, request projections. `noise` and `computer`: Noise responder, upstream Dot attachment and computer controls.

It does not own the carrier processes, sockets and relay framing (`apps/runtime/src/dots`), the CCA executor (`../cca`) or the relay's access operations (`apps/runtime/src/connector`).

## Layout

| Path | Responsibility |
| --- | --- |
| `native.rs`, `native/` | `Host`, Channels, pins, controller, lifecycle, `direct` grants, executor scope and deferred authorization. |
| `access.rs`, `enrollment.rs`, `enrollment/` | Preference state with compare-and-set revisions; enrollment phases, registry and Codex Desktop identity headers (`cca_headers.rs`). |
| `conversation/` | Dot conversation service, durable history, REST client, readiness. |
| `decisions.rs`, `authority.rs`, `projection.rs` | Decision services, admission, option and question projections. |
| `computer.rs`, `noise.rs` | Upstream attachment methods and controls; Noise handshake and ciphers. |

## Rules

- A malformed or unreadable access preference fails closed; owner validators deny it. Replacing configuration, access or the credential retires the connection and its Channels.
- The relay carries only `dots.get`, `dots.set`, `dots.attach`, `dots.detach` and `dots.remove`; thread operations list `LOCAL_CLIENT` only.
- The enrolled socket supplies the environment identity. Reject an incoming frame whose `env_id` differs, and retire connection and stream state together.
- Secrets (tokens, signed URLs, registration IDs, Noise material) never reach logs, status or errors; report fixed categories.
- Root listings, catalogs, the controller `session_list` page and root pending reads select candidates from `SessionIndex`; selection grants nothing. Their Channel validation and store-backed decision reads run through `Channel::off_reactor` (`exec::spawn_blocking`), never inline on a `compio` worker.
- With access allowed, the native host executor runs as the host user without per-operation YCoding approval. Say so wherever you document it; ordinary executor clients keep Permission and Guardrail.

## Changing it

1. Reproduce in `tests/dots_<area>.rs` (`dots_access`, `dots_native`, `dots_native_headers`, `dots_noise`, `dots_projection`, `dots_retirement`, `dots_computer_*`); in-source cases are `enrollment_tests.rs`, `enrollment/registry_tests.rs`, `native/executor_scope_tests.rs`.
2. A change to access, status or decision shapes starts in `apps/schema` and `protocol/ycoding/v5` with the TypeScript bindings, then the spec. Carrier changes go in `apps/runtime/src/dots` with their own tests.
3. Update [executor bridge](../../../../docs/executor-bridge.md) and [Native Dots and the app-server](../../../../docs/architecture.md#native-dots-and-the-app-server).

## Checks

```sh
cargo test --locked -p ycoding-core --test dots_access --test dots_native --test dots_native_headers --test dots_noise
cargo test --locked -p ycoding-core --test dots_projection --test dots_retirement --test dots_computer_controls --test dots_computer_target --test config_dots
cargo test --locked -p ycoding-core --lib dots::
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```

Stubbed and loopback tests do not establish live interoperability with the upstream relay or Dot backend; report those as unrun.
