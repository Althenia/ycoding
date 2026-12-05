# Specs guide

`specs/` holds cross-module contracts and decision records that are hard to recover from one source file. It must never replace executable behavior, `apps/schema`, `protocol/ycoding/v5` or the pages in `docs/`, and it must never present a proposal as current.

[`README.md`](./README.md) owns the index, the [authority table](./README.md#authority) and the [maintenance rules](./README.md#maintenance-rules). Read them first; this guide does not restate them.

## Kinds of file

| Kind | Where it is listed | Rule |
| --- | --- | --- |
| Current contract | [Current contracts](./README.md#current-contracts) | Explains an invariant across modules without copying types. Keep it true to source. |
| Decision record or proposal | [Decisions and proposals](./README.md#decisions-and-proposals) | Opens with a `Status:` line (`Proposed; not implemented`, `Implemented`, `Historical`). Change the status only from evidence, and never describe a proposal as shipped. |
| Historical | [Historical context](./README.md#historical-context) | `schema-changelog.md` and the lifecycle record keep old names on purpose. Do not rewrite them to current names. |

## Rules

- Where a contract and the source disagree, the source wins. Several contracts still name TypeScript modules, HTTP routes and `packages/` paths that this workspace does not contain; correct what you touch, and do not copy such a path into new text.
- Link to `apps/schema` or `protocol/ycoding/v5` instead of copying shapes. A change to either is a public-contract change: update the owning contract here and the checked-in bindings in the same change.
- Add a file only for a cross-module contract or a recorded decision, and list it in `README.md` in the matching table. Put actionable work in an issue or in `plans/`.
- A spec change that alters user-visible behavior also updates the owning page in `docs/` (`runtime.md`, `configuration.md`, `architecture.md`; see [Required updates](../docs/README.md#required-updates)).
- Verify each claim against source or a test before writing it, and check every relative link and anchor.

## Checks

No test reads these files. Re-read each changed file's links, anchors and named paths, and confirm any cited symbol, route or test exists. When the change follows a code change, run that change's own checks from the root `AGENTS.md` table.
