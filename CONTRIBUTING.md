# Contributing to YCoding

This page covers the workflow: how to get a checkout, build it, find the component you need, and prove a change. [Architecture](./docs/architecture.md) explains how the parts fit; [AGENTS.md](./AGENTS.md) lists the invariants a change must keep.

## Checkout and worktrees

Clone the repository and work from the latest `main`:

```sh
git clone https://github.com/Althenia/ycoding.git
cd ycoding
git fetch origin main
```

Do each change in its own worktree on a named branch, so the main checkout stays clean and several changes can be open at once:

```sh
git worktree add -b fix-scroll-state ../ycoding-fix-scroll-state origin/main
cd ../ycoding-fix-scroll-state
```

- Branch names are at most three words joined by hyphens, with no slashes or type prefixes: `session-recovery`, `fix-scroll-state`.
- Record the base commit (`git rev-parse HEAD`) in your pull request.
- Before integrating, rebase onto the current `origin/main` and rerun the checks your change invalidates. Remove the worktree with `git worktree remove <path>` after the branch has merged.
- All worktrees of one repository share its repository memory and Harness² lessons, because both are keyed by the Git common directory. A running managed runtime is also shared; do not start a second one for a worktree.

## Setup

| Tool | Needed for | Version source |
| --- | --- | --- |
| Rust | Every crate under `apps/` | `rust-version` in [`Cargo.toml`](./Cargo.toml); CI pins the toolchain in `.github/actions/setup-rust/action.yml` |
| `protoc` | Building `ycoding-protocol` (`apps/protocol/build.rs`) | `.github/actions/setup-rust/action.yml` |
| Bun | `apps/web`, `apps/shared`, `infra/cloudflare`, `extensions/`, `script/*.ts` | `.github/actions/install-bun/action.yml` |
| Python 3 | `script/rust-workspace-check.py` | Any current Python 3 |

Build the terminal client and the runtime:

```sh
cargo build --locked -p ycoding-tui -p ycoding-runtime
```

Run the build with a private runtime that belongs to that terminal:

```sh
target/debug/ycoding-tui --standalone .
```

The private runtime reads the same YCoding data, config, state and cache directories as an installed copy. They follow `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME`; point those at scratch directories when a change needs an isolated store.

Install JavaScript dependencies with `bun install` in each new worktree before running a Bun test, and build the web app with `bun run build:web`.

## Where things live

| You want to change | Look in | Then read |
| --- | --- | --- |
| A public shape or durable event payload | `apps/schema` | [Architecture: ownership](./docs/architecture.md#ownership) |
| Bounded native crash records | `apps/crash` | [Runtime: crash records](./docs/runtime.md#crash-records) |
| An operation, its roles, or a wire message | `protocol/ycoding/v5`, `apps/protocol` | [Architecture: transport](./docs/architecture.md#transport) |
| Session admission, execution, tools, permissions, guardrails | `apps/core/src/session`, `apps/core/src/tools`, `apps/core/src/process` | [Runtime](./docs/runtime.md) |
| Provider request and response formats | `apps/ai` | [Provider efficiency](./docs/provider-efficiency.md) |
| Storage tables and upgrades | `apps/store` | [Architecture: storage](./docs/architecture.md#storage) |
| Operation handlers, listeners, startup, the remote connector | `apps/runtime` | [Architecture: executables](./docs/architecture.md#executables) |
| Memory, Recall, Harness² | `apps/core/src/resources/memory`, `apps/core/src/resources/recall`, `apps/core/src/session/recall.rs`, `apps/core/src/harness` | [Memory](./docs/memory.md), [Cue & Recall](./docs/cue-retrieval.md), [Harness](./docs/harness.md) |
| Runtime discovery, the client connection, event streams | `apps/client`, `apps/moq` | [MoQ transport](./specs/moq-transport.md) |
| The terminal interface and screen finder | `apps/tui` | [`apps/tui/AGENTS.md`](./apps/tui/AGENTS.md), [`apps/tui/DESIGN.md`](./apps/tui/DESIGN.md) |
| The macOS app | `apps/desktop` | [`apps/desktop/DESIGN.md`](./apps/desktop/DESIGN.md) |
| The browser workspace and public site | `apps/web`, `apps/shared` | [`apps/web/AGENTS.md`](./apps/web/AGENTS.md), [`apps/web/DESIGN.md`](./apps/web/DESIGN.md) |
| The relay | `infra/cloudflare` | [Remote deployment](./docs/remote-deployment.md) |
| Browser extensions | `extensions/` | [Browser extension](./docs/browser-extension.md) |
| Meeting capture, evidence and review | `apps/core/src/meeting/`, `apps/runtime/src/meeting.rs`, `apps/runtime/src/meeting/`, `apps/store/src/meeting/`; embedded page and Whisper worker in `extensions/meeting/` | [Meeting paths and consumers](./docs/meeting-intelligence.md#ownership-and-checks), [v5 inventory](./specs/wire-operation-inventory.md#engineering-review) |
| Release tooling | `script/`, `.github/workflows` | [Release targets](./docs/releases/README.md) |

Every crate, and each folder with its own rules, carries an `AGENTS.md` that says what the folder owns, its layout, the rules specific to it, how to change it and which checks to run. Read the nearest one before you edit: for example [`apps/core/AGENTS.md`](./apps/core/AGENTS.md), [`apps/runtime/AGENTS.md`](./apps/runtime/AGENTS.md), [`apps/tui/AGENTS.md`](./apps/tui/AGENTS.md), [`protocol/AGENTS.md`](./protocol/AGENTS.md), [`infra/cloudflare/AGENTS.md`](./infra/cloudflare/AGENTS.md), [`script/AGENTS.md`](./script/AGENTS.md) and [`docs/AGENTS.md`](./docs/AGENTS.md). A folder guide adds to this file and the root [`AGENTS.md`](./AGENTS.md) and never replaces them.

Dependencies point one way: Schema, then Store, AI and JSONC, then Core, then Runtime; Crash depends on no workspace crate. Clients depend on Protocol, MoQ, Crash and Schema, never on Core or Runtime. `python3 script/rust-workspace-check.py` fails when Schema, Protocol, Crash, Store, AI, Core or Runtime gains or loses a workspace dependency.

### Local Mac inspection

Core uses the pinned [YEcho SDK](./vendor/yecho-v2/PROVENANCE.json) with Meet and Discord. The SDK source tree includes modified inputs, not a clean revision of its base. The workspace check verifies the vendored subset against the full source manifest. Do not edit these files or use a sibling checkout. The importer accepts a fresh, independently verified export only when the destination is absent.

For a local Apple Silicon build, use a private Cargo target and build directory outside the checkout. The Discord helper must be the unmodified darwin-arm64 directory assembled with the verified SDK’s pinned packaging inputs. Set `speech` to the `libycoding_speech.dylib` from the same Cargo build, `helper` to that helper directory and `out` to a fresh absolute path outside the checkout. All input paths must be absolute.

```sh
YCODING_VERSION=0.5.0-local.1 cargo build --locked --offline --release -p ycoding-runtime -p ycoding-tui -p ycoding-desktop --bins
bun script/local-macos.ts "$CARGO_TARGET_DIR/release" "$speech" "$helper" "$out"
```

This stages the CLI, Runtime, extension, native host, Interaction helper, Discord helper and Desktop components for inspection. It does not sign, install, register or start anything. The Desktop components are not an application bundle. Release signing and verification remain mandatory for distribution.

## Making a change

1. Verify the premise. Treat a reported path, symbol, cause or expected behavior as a hypothesis and check it against the checkout.
2. Write the test first. For a behavior change or a bug fix, add a focused test at the lowest external boundary and watch it fail on its assertion before you edit production code.
3. Fix the root cause in every place it occurs. Keep the change scoped; add no placeholder, mock product behavior, or compatibility path for removed behavior.
4. Update the documentation in the same change (see [Documentation](#documentation)).
5. Run the checks below on the final diff.

## Checks

For runtime resource or transport work, use the [disposable lifecycle and mixed load checks](./apps/runtime/README.md#local-lifecycle-and-mixed-load). Calibrate a matching release baseline before evaluating the candidate. Keep local provider fixtures, transport impairment and process measurements separate from CI unit cases.

Run named test files or cases for the behavior you changed and the contracts it touches. Do not run whole-workspace suites as a substitute; the root `bun test` script fails on purpose.

Rust:

```sh
cargo test --locked -p ycoding-tui --bin ycoding-tui message::tests::completed_skill_uses_recorded_output_name -- --exact
cargo fmt --all -- --check
cargo clippy --locked -p ycoding-crash -p ycoding-jsonc -p ycoding-client -p ycoding-tui --all-targets -- -D warnings
python3 script/rust-workspace-check.py
python3 -B script/yecho-sdk.py
```

Replace the test path with the cases you changed. Integration tests live under each crate's `tests/` directory, for example `cargo test --locked -p ycoding-core --test session_runner_integration <case>`.

TypeScript:

```sh
bun test --cwd apps/web ./src/content/changelog.test.ts
bun run lint
bun run typecheck
bun run check:cloudflare
```

Replace the test file with the ones you changed. `bun run check:cloudflare` applies when you touch `infra/cloudflare`. Browser-driven suites under `apps/web/verify` need Chrome or Chromium 152 or newer; [`apps/web/AGENTS.md`](./apps/web/AGENTS.md) has the commands.

Repository-wide:

```sh
bun run check:rust-notices
git diff --check
```

`bun run check:rust-notices` applies when Rust dependencies or bundled licenses change.

A change that the terminal shows needs a TUI render, component or integration test that proves the displayed result. A change to a visual surface needs the design-drift tests named in the nearest `DESIGN.md`.

Unit tests fake only external boundaries. Real browsers, listening servers and packaged executables belong to the named integration suites and run locally; say which kind of evidence you have.

## Documentation

Change the page that owns the behavior, in the same change:

| Change | Update |
| --- | --- |
| Product scope or a supported surface | `README.md`, `docs/product-direction.md` |
| Component ownership, dependency direction, transport, storage, recovery | `docs/architecture.md` |
| Session, autonomy, subagent, Project, skill or transcript behavior | `docs/runtime.md` |
| Configuration or the command surface | `docs/configuration.md` |
| Memory, Recall or Harness² | `docs/memory.md`, `docs/cue-retrieval.md`, `docs/harness.md` |
| A cross-module contract | the relevant file under `specs/` |
| A contributor rule, folder layout, ownership, command or required check | every affected `AGENTS.md`, `CONTRIBUTING.md`, and `README.md` |
| A visual rule | the owning `DESIGN.md` |

Write documentation as a specification of current behavior. Do not narrate history, and keep proposals in clearly marked proposal documents. [The documentation index](./docs/README.md) has the full placement and authoring rules.

## Commits and pull requests

Use a Conventional Commit subject: `type(scope): summary`, with type `feat`, `fix`, `docs`, `chore`, `refactor` or `test`.

```text
fix(tui): preserve transcript row residency
docs: document the event feed
```

One commit is one complete, verified change: code, tests and documentation together. Leave unrelated working-tree changes out.

A pull request states:

- the problem and its verified root cause;
- the behavior that changed;
- the base commit, and each command you ran with its result;
- what is incomplete, blocked or unverified;
- documentation or migration impact.

Do not report a check as passing unless its command finished successfully on the final diff.

## Names

Write `YCoding` in prose and `ycoding` in commands, packages, paths and identifiers.
