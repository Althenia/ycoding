# CCA guide

`cca` is the Dots CCA executor: YCoding's own implementation of the Codex exec-server process and filesystem protocol, plus the private Library and MCP helper channel the remote harness uses. It must never run the bundled Codex binary as an exec-server, and no field the harness supplies may widen local authority. The contract is [specs/dots-cca-executor.md](../../../../specs/dots-cca-executor.md).

## Owns

- Executor operations: process start, read, write, signal, terminate; filesystem and extended filesystem calls; HTTP requests.
- Policy: `PathUri` decoding, Location containment, environment construction, argv bounds.
- The per-process network proxy, MITM certificate authority and upstream trust roots, credential brokering, shell snapshots, capability discovery, the Library helper, process transcripts and the executor-local TOML reader.

It does not own sockets, Noise framing, relay transport or the RPC dispatch loop (`apps/runtime/src/dots/carrier`), the native Session-prompt connector (`../dots`) or ordinary shell execution (`../platform/shell`).

## Layout

| Path | Responsibility |
| --- | --- |
| `executor.rs` | The executor service, grants, process groups, output retention. |
| `policy.rs`, `environment_config.rs`, `toml.rs` | Containment, sandbox and network request mapping, environment construction, executor-local TOML. |
| `fs_extended.rs`, `http.rs`, `discovery.rs`, `connection.rs`, `library.rs` | Extended filesystem, HTTP, capability roots and read trees, Library channel. |
| `network_proxy.rs`, `mitm_ca.rs`, `upstream_roots/` | Managed proxy and interception, issued leaf certificates, bundled and platform trust roots. |
| `credential_broker.rs`, `shell_snapshot.rs`, `transcript.rs`, `value.rs`, `encoding.rs`, `signal.rs`, `error.rs` | Credential boundary, replayed shell state, process recording, shared helpers. |

## Rules

- For an ordinary policy-bound client the effective policy is the intersection of the harness request, local Permission rules and SessionGuardrail rules. A local **Allow access** grant uses the native host executor with the host user's authority; keep the two paths distinct.
- Authorize before any side effect, reads included, through a grant holding a Permission assertion and a guardrail reservation on a durable Session. Release each grant exactly once: per-operation grants when the operation settles, a `process/start` grant after the process exits and its output drains.
- Decode every `PathUri` strictly, canonicalize with symlink resolution and require it inside the connection's Location roots. A write target that does not exist resolves against its nearest existing ancestor.
- Build the process environment after the shell grant: a missing policy keeps the minimal local base, the secret-name filter cannot be disabled, entries are capped at 256 and 64 KiB, and values never enter errors.
- No enforceable sandbox backend exists: a process runs with host-user authority and reports `sandboxType: "none"`; a restricted sandbox request is denied, not simulated.
- Nothing replays: a dropped socket or uncertain registration ends the attempt, and an RPC with an unknown outcome is never retried. Secrets never reach logs, telemetry, status or errors.
- `upstream_roots/bundled.rs` and `tests/digests.rs` come from `upstream_roots/transform.py`; keep `PROVENANCE.md` and the license files and never hand-edit them.

## Changing it

1. Reproduce in `tests/cca_executor.rs`, `cca_authorization_deferral.rs`, `cca_environment_config.rs`, `cca_toml.rs` or `cca_lossless_boundary.rs`; unit cases sit in `network_proxy/interception_tests.rs`, `mitm_ca/upstream_tls_tests.rs` and `upstream_roots/tests/`.
2. Wire shapes follow the pinned upstream protocol named in the spec. Carrier changes go in `apps/runtime/src/dots/carrier`.
3. Update the spec, [executor bridge](../../../../docs/executor-bridge.md) and [Native Dots and the app-server](../../../../docs/architecture.md#native-dots-and-the-app-server).

## Checks

```sh
cargo test --locked -p ycoding-core --test cca_executor --test cca_authorization_deferral --test cca_environment_config --test cca_toml --test cca_lossless_boundary
cargo test --locked -p ycoding-core --lib cca::
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```

`tests/dots_contract_cases.md` lists the contract cases. Loopback tests do not prove live upstream interoperability; report that as unrun.
