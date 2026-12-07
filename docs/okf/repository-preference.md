---
type: Repository Preference
title: Coding Conventions and Repository Standards
description: Project-wide conventions for Rust and TypeScript style, required checks,
  branches and commits that the YCoding repository's tracked instructions and lint
  configuration establish.
tags:
- conventions
- required-checks
- rust-style
- typescript-style
- commit-format
sources:
- id: agents
  resource: repo:///AGENTS.md
- id: contrib
  resource: repo:///CONTRIBUTING.md
- id: oxlint
  resource: repo:///.oxlintrc.json
- id: ast-grep
  resource: repo:///script/ast-grep/sgconfig.yml
- id: rule-alias
  resource: repo:///script/ast-grep/rules/no-import-alias.yml
- id: rule-json
  resource: repo:///script/ast-grep/rules/no-json-parse-cast.yml
- id: rule-star
  resource: repo:///script/ast-grep/rules/no-star-import.yml
generated:
  by: ycoding/0.14.0
  at: '2026-12-05T09:06:45Z'
verified: []
---

## Scope

The YCoding workspace is Rust crates under `apps/`, with TypeScript only in `apps/web`, `apps/shared`, `infra/cloudflare`, `extensions/` and `script/`.[^agents]

## Style

YCoding changes solve the verified requirement or root cause with the smallest complete change, inline single-use logic, and extract a helper only when it is reused or names a real concept.[^agents] YCoding Rust code runs on thread-per-core `compio` with runtime-neutral sync primitives and zero direct dependencies on `tokio*`, `reqwest`, `rmcp`, `qmux`, `web-transport-moq`, `web-transport-trait`, or `moq-noq` (`python3 script/rust-workspace-check.py` enforces this boundary), keeps `cargo fmt` clean and Clippy free of warnings, and handles cancellation, ordering and shared mutable state explicitly.[^agents]

YCoding TypeScript code uses Bun APIs where they fit, avoids `any`, `try`/`catch`, `else` and reassignment, relies on inference, prefers `flatMap`, `filter` and `map` with type guards, and uses dot access instead of destructuring.[^agents] YCoding TypeScript code never aliases or star-imports and imports a module's own exported namespace by name.[^agents]

## Lint Configuration

The YCoding oxlint configuration enables type-aware linting, warns on the suspicious category, and warns on floating promises.[^oxlint] The YCoding ast-grep configuration loads pattern rules from its `rules` directory.[^ast-grep] Those YCoding pattern rules reject import aliases, casts applied to `JSON.parse`, and star imports.[^rule-alias][^rule-json][^rule-star]

## Tests and Checks

YCoding contributors write the regression test first and watch it fail on its assertion before changing production code.[^agents] YCoding checks run named test files or cases for the changed behavior and never a whole-workspace suite, and the root `bun test` script fails on purpose.[^contrib] A YCoding change that the terminal displays needs a TUI render, component or integration test that proves the displayed result.[^contrib] YCoding unit tests fake only external boundaries, while real browsers, listening servers and packaged executables belong to named integration suites that run locally.[^contrib]

## Worktrees, Branches and Commits

YCoding contributors do each change in its own Git worktree on a named branch and rebase onto the current `origin/main` before integrating.[^contrib] All worktrees of one YCoding repository share its repository memory and Harness² revisions, because both are keyed by the Git common directory, and a running managed runtime is also shared, so a worktree does not start a second one.[^contrib] YCoding branch names have at most three words joined by hyphens, with no slashes or type prefixes.[^agents] YCoding commit and pull request titles use `type(scope): summary` with type `feat`, `fix`, `docs`, `chore`, `refactor` or `test`, and one commit is one complete, verified change.[^agents]

## Documentation

YCoding documentation specifies current behavior, narrates no history, carries no status banners, and keeps proposals out of current-behavior pages.[^agents]

## Related Concepts

- [Component Architecture and Ownership](./architecture.md)
- [Repository Resources and Discovery](./repository-resources.md)
- [Configuration Surfaces](./configuration.md)

[^agents]: repo:///AGENTS.md
[^oxlint]: repo:///.oxlintrc.json
[^ast-grep]: repo:///script/ast-grep/sgconfig.yml
[^rule-alias]: repo:///script/ast-grep/rules/no-import-alias.yml
[^rule-json]: repo:///script/ast-grep/rules/no-json-parse-cast.yml
[^rule-star]: repo:///script/ast-grep/rules/no-star-import.yml
[^contrib]: repo:///CONTRIBUTING.md
