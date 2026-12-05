# Process guide

`process` holds the Session guardrail service: deterministic classification of high-impact actions, reservations against family capacity limits, and the review flow for one root Session family. It must never become a sandbox ([Session guardrails](../../../../docs/runtime.md#session-guardrails), [specs/session-guardrails.md](../../../../specs/session-guardrails.md)).

## Owns

- `guardrails/mod.rs`: `classify`, standard rules (catastrophic denies, hard reviews, the ordinary outside-repository review), custom-rule layers, `read_only_shell`, `shell_file_targets`, `outside_targets`.
- `guardrails/shell.rs`, `paths.rs`, `repository.rs`: the bounded shell recognizer, path resolution and repository containment.
- `guardrails/service.rs`: reservations, review requests and replies, `always` approvals, YOLO admission and limits (default 8 shells, 8 subagents, 16 pending reviews, 60 s shell wait).
- `guardrails/decision.rs`: the `Evaluator` boundary for graded verdicts and timeouts.

It does not own permission rules (`../tools/policy`), the review box (`../session/review*.rs`), custom rule file discovery (`../resources`) or operating-system confinement; no shell sandbox backend exists ([current behavior](../../../../docs/architecture.md#current-behavior-and-proposals)).

## Layout

| Path | Responsibility |
| --- | --- |
| `guardrails/mod.rs` | Classification, standard rule IDs (`standard.review.*`), custom layers. |
| `guardrails/shell.rs` | Shell recognizer; read-only detection is reused by Project coordinator denies. |
| `guardrails/paths.rs`, `repository.rs` | Resolve targets against the working directory; repository containment. |
| `guardrails/service.rs`, `decision.rs` | The service and the evaluator trait, grading instructions, `VERIFY_TIMEOUT`, `GRADE_TIMEOUT`. |

## Rules

- Classification is deterministic code plus Markdown custom rules. Hard reviews offer only Allow once and Deny and are never settled by Auto, a Goal, a custom allow or a reusable approval. Evaluators verify or grade a match; they add no rules.
- The recognizer is bounded: it does not see aliases, substitutions, `sh -c` payloads, `eval` or `xargs`. Do not call it a sandbox or claim coverage without a classification test.
- `Allow for this session` stores approved outside directories as a durable `session.guardrail.approved` event on the root Session. Each action is freshly evaluated first, and the approval never settles a deny or a hard review. Nothing here stores command-prefix approvals.
- YOLO admits an action before classification. Auto settles ordinary standard reviews only while defer is off.
- Review payloads store redacted action and resource text; the fingerprint covers the unredacted request.

## Changing it

1. Add the failing case to `tests/guardrail_classification.rs`, `guardrail_shell_admission.rs`, `guardrail_service.rs` or `guardrail_service_decisions.rs`; fixtures are under `tests/fixtures/guardrails/`.
2. Rule IDs, reasons and event payloads are public: change `apps/schema` and `protocol/ycoding/v5` first, with the bindings.
3. Update the runtime section above, the spec and the [guardrail guide](../../../../docs/guardrails-and-provider-usage.md).

## Checks

```sh
cargo test --locked -p ycoding-core --test guardrail_classification --test guardrail_shell_admission --test guardrail_service
cargo test --locked -p ycoding-core --test guardrail_service_decisions --test guardrail_decision --test guardrail_provenance_projection
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
