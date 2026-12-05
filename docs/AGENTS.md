# Docs guide

`docs/` holds the maintained engineering and operator documentation. Each page specifies current behavior and has one job. It must never describe a proposal as shipped, and nothing here is published to the web build.

[`README.md`](./README.md) owns the page index, [placement](./README.md#placement), [required updates](./README.md#required-updates) and [authoring rules](./README.md#authoring-rules). Read them before editing.

## Rules

- Change the page that owns the behavior in the same change as the code; find it in the Required updates table. Add a page only when no page has the job.
- Verify each statement against source. Check that every relative link and anchor resolves, each Mermaid diagram renders and each example command exists; no script does this for you.
- Backlog and plan pages ([Not current behavior](./README.md#not-current-behavior)) are exempt from the current-behavior rule and are never cited as behavior.
- Do not copy pages into `apps/web`, which holds the user-facing documentation.
- Release notes live in `releases/` (`v<version>.md`, plus `tui/` and `web/`; see [`releases/README.md`](./releases/README.md)). A release also needs its entry in `apps/web/src/content/changelog.ts`, newest first, and an updated `changelog.test.ts`.
- `examples/ycoding.jsonc` is published by the web build; keep it free of secrets and local paths.

## OKF bundle

`okf/` is an OKF v0.3 bundle that summarizes the pages as linked concepts with `repo:///` sources. It is derived and has no authority. Maintain it with the helper from the `okf-knowledge-bundle` skill (`scripts/okf_helper.py`, which needs PyYAML): edit the page first, then update only the concepts whose cited sources changed, through the helper's `write-concept`.

```sh
python3 <skill>/scripts/okf_helper.py validate --repo . --bundle docs/okf
python3 <skill>/scripts/okf_helper.py visualize --repo . --bundle docs/okf
```

`validate` must report `conformant: true`. `okf/viz.html` is generated; never edit it. Regenerate it with `visualize ... --write --expect-sha256 <previous digest>` and re-run the check until it reports `changed: false`.

## Checks

Re-read each changed page's links, anchors and commands. For a changelog entry run `bun test --cwd apps/web ./src/content/changelog.test.ts`. For a bundle change run the two helper commands.
