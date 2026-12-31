# Platform guide

`platform` is the set of Location-scoped effects tools reach: filesystem, shell and process control, PTY, Git and worktrees, project copies, and the browser, computer and interaction domains. It must never decide authority; a caller asks permission and guardrails first ([Location-scoped platform effects](../../README.md#location-scoped-platform-effects)).

## Owns

- Canonical Location confinement, glob, search, watch and mutation serialization (`filesystem/`).
- Shell execution, process groups and output paging (`shell/`, `process/`), Session-owned PTYs (`pty/`).
- Git and Mercurial inspection, managed worktrees, project copies, repository cache, the ripgrep binary, patch and diff engines.
- The shell sandbox backends and policy (`sandbox/`); browser, computer and interaction domains; keep-awake holds.

It does not own tool definitions or permission checks (`../tools`), guardrail classification (`../process`), durable Session records (`../session`) or native approval prompts (clients).

## Layout

| Path | Responsibility |
| --- | --- |
| `filesystem/` | `Location`, `mutation::Service`, glob, ignore, fuzzy search, MIME table, watcher. |
| `filesystem/watcher/` | Native and fallback startup reservations, cancellable polling and lifecycle fixtures. |
| `shell/`, `process/`, `pty/` | Shell ledger and paging; spawn, descendant ownership and cleanup (`process/macos.rs` reads native identities and group RSS on macOS); PTY transport and control fencing (Unix and Windows). |
| `git/`, `worktree/`, `project_copy/` | VCS access, managed worktrees, copy strategy and collision handling. |
| `sandbox/` | OS confinement (macOS Seatbelt, Linux bubblewrap) selected by `ExecutionMode`. Full Access uses no YCoding sandbox. A one-command escalation in a Sandboxed Session retains the macOS agent automation restrictions. |
| `browser/`, `computer/`, `interaction/`, `keep_awake/` | Selected-tab browser, native computer, Session Interaction (with the capability-routed live-control planner in `interaction/planner/` and shared steering admission in `interaction/admission.rs`), keep-awake. |
| `patch.rs`, `diff.rs`, `repository_cache.rs`, `ripgrep_binary.rs`, `project_identity.rs` | Engines and shared data. |
| `interaction/flow.rs` | Job-scoped Chrome lease and typed steps. Check Session, generation, job, revision and transfer identity. Stop and takeover take precedence over a late result. |

## Rules

- Platform code takes an already-authorized request. A resolved `Target` grants no permission; `Location::resolve_mutation_authorized` is the entry that asserts `Permissions` for an external target.
- Confinement rejects lexical and existing-symlink escapes and assumes trusted filesystem ownership; it is not an operating-system sandbox. Client shell confinement comes from `sandbox::prepare`, which never falls back to unconfined execution and reports an unavailable or unconfinable backend as a typed `sandbox::Unavailable` inside an `Unsupported` `io::Error`. The shell tool asks `sandbox_escalation` (for `escalate: true` or that typed error) before running an escalated command. Keep the Session's execution mode distinct from that one-command approval.
- Cooperating writes serialize by canonical target within a Location service; `write_if_unchanged` compares and writes under one lock.
- Keep `cfg(unix)`, `cfg(windows)` and macOS branches compiling in step: a new syscall path needs its other-platform counterpart or an explicit unsupported error.
- Browser and computer control require verified platform grants and fencing. A named Mac window requires a signed runtime peer, a matching target and a visible Stop panel ([browser extension](../../../../docs/browser-extension.md), [computer use](../../../../docs/computer-use.md), [specs/browser.md](../../../../specs/browser.md), [specs/interaction.md](../../../../specs/interaction.md)).
- `filesystem/mime_data.rs`, `filesystem/corpus.json` and the license files beside them come from `filesystem/generate.ts`, which takes installed minimatch, fuzzysort, mime-types and mime-db package directories as arguments. Do not hand-edit them.

## Changing it

1. Write the failing test first: `tests/filesystem_*.rs`, `shell_*.rs`, `pty_*.rs`, `process_*.rs`, `git_parity.rs`, `worktree_*.rs`, `browser_*.rs`, `computer_*.rs` or `interaction*.rs` (fixtures: `tests/filesystem_fixture.rs`, `tests/shell_temp/`).
2. Keep the effect free of policy; a tool calls it from `../tools/builtin/<tool>.rs` after `LeafPolicy`.
3. Update the core README section above and the owning doc or spec for the domain.

## Checks

```sh
cargo test --locked -p ycoding-core --test 'filesystem_*' --test 'git_*' --test 'worktree_*' --test 'shell_*'
cargo test --locked -p ycoding-core --lib platform::filesystem::watcher:: -- --test-threads=1
cargo test --locked --release -p ycoding-core --lib platform::filesystem::watcher::lifecycle::large_tree_fallback_profile -- --exact --ignored --nocapture
cargo test --locked -p ycoding-core --test pty_platform --test pty_transport --test process_group --test process_spawner
cargo test --locked -p ycoding-core --test browser_lifecycle --test computer_service --test interaction --test interaction_live --test live_control_planner   # browser, computer, interaction
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-core --all-targets -- -D warnings
```
