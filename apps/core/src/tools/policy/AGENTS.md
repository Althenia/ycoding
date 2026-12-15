# Tool policy guide

`policy` decides whether a tool call, question or Form may proceed: permission rules and requests, root-family durable approvals, POSIX shell prefix parsing, the child-Session ceiling, and question and Form lifetimes. It must never let an approval, a Goal, an answer mode or prompt text widen a deny ([authority invariants](../../../../../AGENTS.md#authority)).

## Owns

- `Permissions` (`permissions.rs`): rule evaluation, the pending ask map, replies, durable root-family `session.permission.approved.1` grants tagged with execution mode, remembered project rules (`SavedPermissions`), Auto settlement, deferral into the review box.
- `shell_prefix.rs`: POSIX shell segment splitting, transparent wrapper unwrapping (`timeout`, `nohup`, `nice`, `env`), `<token> *` prefix grants, exact-line fallback, and Windows exact-line targets.
- Questions and Forms (`questions.rs`, `forms.rs`) and Goal-owned answers (`goal_answer.rs`); helper-model roles and deadlines (`helper.rs`); ceiling deny inheritance (`ceiling.rs`); shared authority state (`state.rs`).

It does not own guardrail classification (`../../process`), per-call plumbing (`../context/policy.rs`), Project coordinator rules (`../../coordination/authority.rs`) or the review box (`../../session/review*.rs`).

## Layout

| Path | Responsibility |
| --- | --- |
| `permissions.rs` | `Permissions::ask`, `reply`, `reject`, `assert`, durable root-family grants, and rule evaluation. |
| `shell_prefix.rs` | `shell_targets` and `shell_targets_for_platform` POSIX prefix parsing and fallback. |
| `mod.rs`, `state.rs` | Wildcard matching, judged values and grades (0.8 answer threshold); `Authority`, `SessionAuthority`, `Wait`, events. |
| `questions.rs`, `questions/spending.rs`, `forms.rs`, `forms/validation*` | Question and Form services, automatic answers, spending limits, field validation. |
| `helper.rs`, `goal_answer.rs`, `ceiling.rs` | Helper roles, Goal reconsideration, deny-only inheritance. |

## Rules

- Evaluation order is fixed: Project coordinator deny, then configured rules (agent rules plus the Session ceiling) for a deny, then configured rules, saved project rules, and durable root-family `session.permission.approved.1` grants matching the active execution mode (`Sandboxed` grants apply only while `Sandboxed`; `FullAccess` grants apply in both modes), then Auto settlement. A rule is `{action, resource, effect}`; the last match wins and an unmatched request is `ask`. Never reorder these steps. A native Antigravity ACP launch is not a coordinator tool command. Its private launch marker stays in memory through permission rechecks; the configured `shell` rules, ceilings, reviews and guardrails still apply. An ordinary `shell` request cannot opt into this distinction.
- A reply must name the current request and pass the rule check again. A `reject` settles the Session's other pending asks; an `always` reply writes a durable root-family `session.permission.approved.1` grant tagged with the active execution mode (never a project rule) and settles asks it now allows.
- `ceiling::inherit` copies denies only.
- Keep new question-tool Forms hidden during assessment. Validate defaults and unique recommendations first under Answers Auto, then use the hidden helper through the selected provider context. Publish one reply on success or surface the original fields for live input or durable Review. Never reassess a deferred answer.
- Permissions Auto settles every `ask` (including explicit-decision requests and prior rejections) while keeping configured denies, ceilings, coordinator denies, and native spending enforced.

## Changing it

1. Reproduce in `tests/permission_shell_prefix.rs`, `policy_permissions.rs`, `policy_rules.rs`, `question_assessment.rs` or `form_*.rs`; shared fixtures are `tests/policy_fixture.rs` and `tests/authority_flow_support/`.
2. A request, reply or event shape starts in `apps/schema` and `protocol/ycoding/v5`; update the bindings and `specs/` with it.
3. Update [Autonomy](../../../../../docs/runtime.md#autonomy), [Trace: a tool approval](../../../../../docs/architecture.md#trace-a-tool-approval) and [specs/decisions.md](../../../../../specs/decisions.md).

## Checks

```sh
cargo test --locked -p ycoding-core --test permission_shell_prefix --test policy_permissions --test policy_rules --test policy_helper --test permission_decision_modes
cargo test --locked -p ycoding-core --test question_assessment --test form_lifecycle --test form_formats --test form_assessment
cargo test --locked -p ycoding-core --test authority_flow --test child_permission_inheritance --test decision_admission
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
