# Contributing to YCoding

YCoding is a terminal coding agent. Contributions must preserve the current runtime, explicit package boundaries, and documented behavior.

## Before changing code

Read:

- [`AGENTS.md`](./AGENTS.md)
- [`docs/README.md`](./docs/README.md)
- [`docs/architecture.md`](./docs/architecture.md)
- The nearest package-level `AGENTS.md`

Verify user-supplied paths, symbols, causes, and expected behavior against the live checkout before implementing them.

## Supported scope

The native workspace is defined in [`Cargo.toml`](./Cargo.toml). The web application and extensions remain separate from the Rust crates.

## Development setup

Use the Rust toolchain required by the workspace manifest. Build the terminal and runtime executables with:

```bash
cargo build --locked -p ycoding-tui -p ycoding-runtime
```

## Testing

Run explicitly selected tests for the changed behavior and affected contracts, then run the relevant non-test checks.

Example:

```bash
cargo test --locked -p ycoding-tui --bin ycoding-tui message::tests::completed_skill_uses_recorded_output_name -- --exact
cargo fmt --all -- --check
```

For a bug fix, add a regression test that fails for the reported behavior before changing production code.

## Code requirements

- Keep changes scoped to the requested outcome.
- Prefer existing code, platform APIs, standard libraries, and installed dependencies over new abstractions.
- Preserve package dependency direction documented in `docs/architecture.md`.
- Do not edit generated, vendor, lock, cache, or tool-managed content except through its owning command.
- Handle cancellation, ordering, shared mutable state, and lifecycle explicitly.
- Do not add placeholders, mock product behavior, or dead compatibility paths.
- Use `YCoding` for product prose and `ycoding` for commands, packages, paths, and identifiers.
- Preserve OpenCode Zen and OpenCode Go names only where they identify the external provider integration.

## Documentation

Update documentation in the same change when behavior or public contracts change:

- Product scope: `README.md` and `docs/product-direction.md`
- Package ownership or dependency direction: `docs/architecture.md`
- Runtime behavior: `docs/runtime.md`
- Public schema or API behavior: the relevant `specs` document
- Migration or legacy-name handling: `docs/ycoding-migration.md`

## Commits

Use a Conventional Commit subject:

```text
fix(tui): preserve transcript row residency
feat(core): add durable hook state
chore(client): regenerate protocol client
```

Keep commits reviewable and do not include unrelated working-tree changes.

## Pull requests

A pull request must state:

- the problem and verified root cause,
- the exact behavior changed,
- the tests and commands executed,
- any incomplete or blocked work,
- documentation or migration impact.

Do not claim a check passed unless its command completed successfully on the final diff.
