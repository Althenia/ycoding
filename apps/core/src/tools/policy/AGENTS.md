# Tool policy guide

`policy` decides whether a tool call, question or Form may proceed: permission rules and requests, the child-Session ceiling, question and Form lifetimes, and the helper models that judge them. It must never let an approval, a Goal, an answer mode or prompt text widen a deny ([authority invariants](../../../../../AGENTS.md#authority)).

## Owns

- `Permissions` (`permissions.rs`): rule evaluation, the pending ask map, replies, saved rules, Auto and YOLO assessment, deferral into the review box.
- Questions and Forms (`questions.rs`, `forms.rs`) and Goal-owned answers (`goal_answer.rs`); helper-model roles and deadlines (`helper.rs`); ceiling deny inheritance (`ceiling.rs`); shared authority state (`state.rs`).

It does not own guardrail classification (`../../process`), per-call plumbing (`../context/policy.rs`), Project coordinator rules (`../../coordination/authority.rs`) or the review box (`../../session/review*.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `permissions.rs` | `Permissions::ask`, `reply`, `reject`, `assert` and rule evaluation. |
| `mod.rs`, `state.rs` | Judged values and grades (0.8 answer threshold); `Authority`, `SessionAuthority`, `Wait`, events. |
| `questions.rs`, `questions/spending.rs`, `forms.rs`, `forms/validation*` | Question and Form services, assessment, spending limits, field validation. |
| `helper.rs`, `goal_answer.rs`, `ceiling.rs` | Helper roles, Goal reconsideration, deny-only inheritance. |

## Rules

- Evaluation order is fixed: Project coordinator deny, then configured rules (agent rules plus the Session ceiling) for a deny, then the autonomy mode, then configured and saved rules. A rule is `{action, resource, effect}`; the last match wins and an unmatched request is `ask`. Never reorder these steps.
- A reply must name the current request and pass the rule check again. A `reject` settles the Session's other pending asks; an `always` reply saves a rule and settles asks it now allows.
- `ceiling::inherit` copies denies only.
- A refused, invalid or late helper judgment escalates; it never approves, and a judgment is never proof of completion.

## Changing it

1. Reproduce in `tests/policy_permissions.rs`, `policy_rules.rs`, `question_assessment.rs` or `form_*.rs`; shared fixtures are `tests/policy_fixture.rs` and `tests/authority_flow_support/`.
2. A request, reply or event shape starts in `apps/schema` and `protocol/ycoding/v5`; update the bindings and `specs/` with it.
3. Update [Autonomy](../../../../../docs/runtime.md#autonomy), [Trace: a tool approval](../../../../../docs/architecture.md#trace-a-tool-approval) and [specs/decisions.md](../../../../../specs/decisions.md).

## Checks

```sh
cargo test --locked -p ycoding-core --test policy_permissions --test policy_rules --test policy_helper --test permission_decision_modes
cargo test --locked -p ycoding-core --test question_assessment --test form_lifecycle --test form_formats --test form_assessment
cargo test --locked -p ycoding-core --test authority_flow --test child_permission_inheritance --test decision_admission
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
