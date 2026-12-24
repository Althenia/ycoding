# Chrome bridge extension guide

`extensions/chrome` is the Manifest V3 extension for the `browser.*` operations: it pairs with the local runtime, lists eligible tabs, and runs fenced actions through `chrome.debugger`. It is not the extension the current release ships (that is [`../interaction-chrome`](../interaction-chrome/AGENTS.md)), and it must never gain site-content host permissions, arbitrary script evaluation, arbitrary CDP commands, or any way to activate, focus or close a tab the user owns.

## Owns

- The extension worker, popup and protocol constants for the paired-tab and agent-owned-tab bridge ([Legacy browser bridge](../../docs/browser-extension.md#legacy-browser-bridge), [`specs/browser.md`](../../specs/browser.md)).
- The control marker: the favicon logo, toolbar badge and native green group marker, specified by [`DESIGN.md`](./DESIGN.md).

It does not own the server side (`apps/core/src/platform/browser`, route `GET /api/browser/connect` in `apps/runtime`), the Interaction tool, or `assets/brand` (the brand generator writes `icons/`; do not edit those PNGs by hand).

## Layout

| Path | Responsibility |
| --- | --- |
| `manifest.json` | Permissions (`alarms`, `debugger`, `storage`, `tabs`, `tabGroups`; optional `history`, `downloads`), loopback host access, CSP, fixed public `key`. |
| `service-worker.js` | Pairing, reconnect alarms, tab inventory, leases, debugger attach, observe and action dispatch, marker lifecycle. |
| `protocol.js` | `VERSION`, size and count limits, loopback URL validation, reconnect backoff, credential-free page projection. |
| `indicator.js` | Marker SVG, `tokens` and `timing`; the values `DESIGN.md` documents. |
| `group-marker.js` | Native green group marker with saved appearance and restore. |
| `popup.html`, `popup.css`, `popup.js` | Pairing and status popup; `fonts.js` holds the embedded Geist data. |
| `icons/` | Generated icon PNGs. |
| `test/` | Bun tests; `test/fixtures/` holds `fake-page.js` and `service-worker.case.js`. |

## Rules

- `VERSION` in `protocol.js` equals `VERSION` in `apps/core/src/platform/browser/protocol.rs` (both 6). Change them together; a worker on another version cannot authenticate.
- The extension connects only to a loopback `http:` address (`validateServerURL`) and requests host access only to loopback. Do not add a host permission, a remote endpoint or an external font or image fetch.
- Trust is the exact extension ID plus a one-time secret or a stored credential. The manifest `key` fixes the ID that the server's origin check expects; never change or remove it.
- Every control path confirms the marker before dispatch and fails the operation when it cannot; cleanup runs, bounded, before the debugger detaches. Marker commands for one tab stay ordered. Rules X1 to X13 in `DESIGN.md` bind each of these.
- Never write the page title, typed text, Session titles or URLs into the page. Report only query-free, credential-free pages (`safePage`).
- Sensitive fields (password, one-time code, payment, secret-named) fail closed for `fill`, `type` and `key`. Keep limits in `protocol.js`, not inline.
- The folder loads unbundled. `service-worker.js` imports `protocol.js`, `indicator.js` and `group-marker.js`; the file lists `FILES` in `apps/core/src/platform/browser/extension.rs` and `legacyExtensionFiles` in `script/release-layout.ts` omit the last two, so a new module needs both lists checked, and `script/install.test.ts` asserts the legacy list.
- Pairing, permissions and revocation semantics are in `docs/browser-extension.md`; the tool-side permission and guardrail checks are unchanged by extension behavior.

## Changing it

1. Write the failing case first: protocol and limits in `test/protocol.test.js`; worker behavior in `test/service-worker.test.js` (it loads `test/fixtures/service-worker.case.js` with `fake-page.js`); groups in `test/group-marker.test.js`; marker values in `test/indicator.test.js`; popup in `test/popup.test.js`.
2. A visual or token change edits `DESIGN.md` first, then `indicator.js` or `popup.css`; `test/design-md.test.js` fails on drift in either direction.
3. A wire change updates `protocol.js`, `apps/core/src/platform/browser/protocol.rs`, `docs/browser-extension.md` and `specs/browser.md` in one change, with the Rust cases in `apps/core/tests/browser_protocol.rs` or `browser_chrome.rs` and `apps/runtime/tests/browser_websocket.rs`.
4. After editing, reload the extension in `chrome://extensions`.

## Checks

```sh
bun test --cwd extensions/chrome ./test/protocol.test.js ./test/service-worker.test.js ./test/design-md.test.js
bun test --cwd extensions/chrome ./test/popup.test.js ./test/group-marker.test.js ./test/indicator.test.js
bun run lint
python3 ~/.agents/skills/daedalus/scripts/design_md.py lint extensions/chrome/DESIGN.md --strict
```

The first command is the CI set ([`test.yml`](../../.github/workflows/test.yml)); `bun run test:extension` runs every file in this folder. `fonts.js` and the font block in `popup.css` are generated from `assets/brand/fonts` with `bun script/extension-fonts.ts`; `test/fonts.test.js` fails when they drift. The test paths in `DESIGN.md` that name `packages/server` and `packages/cli` do not exist either; native tab-strip pixels, the debugger infobar and native Cancel stay manual Chrome checks.
