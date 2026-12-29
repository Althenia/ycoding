# Process guide

`process` holds the Session guardrail service: deterministic classification of high-impact actions from configuration rules only, reservations against family capacity limits, and the review flow for one root Session family. It must never become a sandbox ([Session guardrails](../../../../docs/runtime.md#session-guardrails), [specs/session-guardrails.md](../../../../specs/session-guardrails.md)).

## Owns

- `guardrails/mod.rs`: `classify`, custom-rule layers, `DEFAULT_RULES` bootstrap assets (`defaults/*.md`), invalid-configuration fail-closed handling.
- `guardrails/shell.rs`, `paths.rs`: bounded read-only shell recognizer (reused by Project coordinator denies) and path helpers.
- `guardrails/service.rs`: reservations, review requests and replies, root-family execution-mode-tagged `always` approvals, Auto approval, and limits (default 8 shells, 8 subagents, 16 pending reviews, 60 s shell wait).

It does not own permission rules (`../tools/policy`), the review box (`../session/review*.rs`), custom rule file discovery (`../resources`), or OS sandbox confinement (`../platform/sandbox`).

## Layout

| Path | Responsibility |
| --- | --- |
| `guardrails/mod.rs` | Classification, custom layers, `DEFAULT_RULES` bootstrap assets. |
| `guardrails/defaults/*.md` | Seeded global default rule files (`destructive-git`, `force-push`, `destructive-sql`, `home-root-deletion`, `dangerous-removal`, `inline-script-execution`, `shell-substitution-and-redirection`, `privilege-and-system-mutation`, `remote-code-and-exfiltration`, `dangerous-sed`). |
| `guardrails/shell.rs` | Shell recognizer; read-only detection is reused by Project coordinator denies. |
| `guardrails/paths.rs` | Resolve targets against the working directory and temporary roots. |
| `guardrails/service.rs` | The guardrail service, reservations, private `session.guardrail.approved.2` grants and v1 replay, and review replies. |

## Rules

- Code enforces only rules loaded from configuration (`allow`, `ask`, `deny`); there is no built-in rule list or hard/normal review split.
- Bootstrap creates the global `guardrails/` directory and missing default files without modifying existing files.
- `Allow for this session` stores approved rule IDs and any shell command scope tagged with the active execution mode (`sandboxed` or `full_access`) as a durable `session.guardrail.approved` event on the root Session (`sandboxed` grants apply only while `sandboxed`; `full_access` grants apply in both modes). Each action is freshly evaluated first, and the approval never settles a `deny`.
- Guardrails Auto approves every `ask` review (default dangerous rules, custom rules, and invalid configuration) regardless of defer while `deny` rules block in every mode. Approve for me evaluates every `ask` review via the hidden `decision` reviewer model with bounded read-only workspace inspection tools, approving once when confident (`>= 0.8`) and escalating fail-closed to the user on risk or uncertainty.
- Review payloads store redacted action and resource text; the fingerprint covers the unredacted request.

## Changing it

1. Add the failing case to `tests/guardrail_classification.rs`, `guardrail_shell_admission.rs`, `guardrail_service.rs` or `guardrail_service_decisions.rs`; fixtures are under `tests/fixtures/guardrails/`.
2. Rule IDs, reasons and event payloads are public: change `apps/schema` and `protocol/ycoding/v5` first, with the bindings.
3. Update the runtime section above, the spec and the [guardrail guide](../../../../docs/guardrails-and-provider-usage.md).

## Checks

```sh
cargo test --locked -p ycoding-core --test guardrail_classification --test guardrail_shell_admission --test guardrail_service
cargo test --locked -p ycoding-core --test guardrail_service_decisions --test guardrail_provenance_projection
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
