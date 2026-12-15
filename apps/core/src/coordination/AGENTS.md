# Coordination guide

`coordination` is the local Project engine: one Master Session, member root Sessions, recorded ownership, the Board, member notifications and native delegated decisions. It must never grant a Session authority that a deny, a ceiling or the Master's family restriction withholds, and never become a second scheduler for Session execution. Behavior is specified in [specs/coordination.md](../../../../specs/coordination.md) and [Local coordination](../../../../docs/runtime.md#local-coordination).

## Owns

- Membership, roles and the ownership calculation (`service.rs`, `authority.rs`).
- The `project` tool's runtime: `create`, `attach`, `assign`, `release`, `remove`, `send`, `answer`, `escalate`, `interrupt`, `inspect`, `list`, `status`, `model`, `continuity`, and Master-only `work`, `track`, `link`, `prioritize`, `resolve`, `decide`, `checkpoint` (`runtime.rs`; the tool definition is `../tools/builtin/project.rs`).
- The Board and its tasks (`runtime/board.rs`), delegated routine decisions and the escalation chain (`decisions.rs`, `decision_context.rs`), and the `ycoding/coordination-voice` role text (`instructions.rs`).

It does not own Session execution (`../session`), subagent tasks (`../session/orchestration`), permission evaluation (`../tools/policy`) or the wire shapes (`apps/schema/src/coordination.rs`, `protocol/ycoding/v5/coordination.proto`).

## Layout

| Path | Responsibility |
| --- | --- |
| `service.rs` | `Service`, `Role` (`Master`, `Supervisor`, `Executor`), `Access`, pause and activation. |
| `authority.rs` | Coordinator scope lookup through ancestors and `execution_rules`. |
| `runtime.rs`, `runtime/board.rs`, `runtime/types.rs` | Control operations, send gate, ownership fence, notification routing; task journal, incremental Board view and dispatch; types. |
| `runtime/work.rs`, `runtime/work_wake.rs` | Tracked outcomes, occurrence and revision checks, Board links, due batches and gated synthetic input to the Master. |
| `runtime/work/continuity.rs` | Read-only Project checkpoints, scoped decision replacement, worker eligibility and revision filtering. |
| `decisions.rs`, `decision_context.rs`, `instructions.rs` | Routine eligibility and escalation records; decision context; role instructions. |

## Rules

- Every Session in the Master's family is a coordinator: `execution_rules` denies its `edit` and every `shell` command `read_only_shell` does not recognize, before configured rules and every autonomy mode. Members and their descendants keep normal rules.
- A live owner is the Master or an unarchived managed subagent the current Master launched whose task is not `cancelling`, `cancelled`, `failed` or `lost`; a stale owner is released and its items go to the Master. Controls, transfers and delivery share one process-local ownership fence.
- Board and roster queries read running state from `SessionIndex`, release store snapshots before waiting for decisions, preserve participant order and recheck the group revision before returning.
- `Service::set_member_execution` is for the local operator only, never a `project` action. Check the Master, revision and member count in the membership transaction and report effective execution from the committed snapshot. Never copy execution on enrollment. The command sets no policy for future members.
- Keep [tracked outcomes](../../../../specs/coordination.md#tracked-project-work) separate from Board execution. Reserve each responsibility’s `checkTaskID` before dispatch and exclude it from rechecks even before linking. Require evidence for every resolution and the current linked `taskID` only for `verified`. Archive closed work atomically with the open-list update. A due batch goes through the normal Master inbox, never a second runner or a permission path. Reconcile its receipt before waking; never replay uncertain work.
- Member notifications reach only the member's live recorded owner. Unowned routine events write to no transcript and wake nobody; material items escalate to the Master as `project_escalation` input.
- A plain `send` is refused at once when the member has a live pending request, the Project is inactive or the concurrency limit is full. A deferred item alone does not refuse `send`. Only `taskTitle` or `dependsOnTaskIDs` queues a Board task. There are no lease controls.
- `answer` settles a routine request in every autonomy mode, but a deny, a ceiling and an explicit-decision or hard request still need their own authority. Failed answers escalate owner, then Master, then the human, with at most four recorded reasons.
- `status` is read-only for the Master and live recorded owner. Keep suspension, staged revert, archival and Project activity visible alongside pending work: idle alone is not readiness.
- Build continuity from the work book, Board and authoritative Session state, never transcript text. Filter at the caller's live binding before computing the revision. Never turn a note or a read into a wake, permission, verification or retry.
- Only the Master creates, attaches, assigns, releases or removes members. Recovery of a member admission never duplicates its input or replays work; the only pause reason set is `interrupted`.

## Changing it

1. Reproduce in `tests/coordination_<area>.rs`: `owner_chain` (ownership), `admission` (admission and restart), `decisions`, `scheduling` (tasks and tracked work). Cover review delivery in `apps/runtime/tests/coordination_binding.rs` and roster retention in `tests/session_retention.rs`.
2. A wire-shape change starts in `apps/schema/src/coordination.rs` and `protocol/ycoding/v5/coordination.proto`, then the bindings and the spec.
3. Update the runtime section, [Execution ownership](../../../../docs/architecture.md#execution-ownership) and keep `instructions.rs` consistent with the ownership calculation.

## Checks

```sh
cargo test --locked -p ycoding-core --test coordination --test coordination_owner_chain --test coordination_admission --test coordination_decisions
cargo test --locked -p ycoding-core --test coordination_scheduling --test coordination_member_family --test coordination_member_autonomy --test project_tool_visibility
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
