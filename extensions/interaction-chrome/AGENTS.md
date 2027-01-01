# Interaction Chrome extension guide

`extensions/interaction-chrome` is the Manifest V3 extension that the macOS package loads unpacked as `ycoding-chrome-extension`. It connects one Chrome profile to the local YCoding service, shows approval and Stop controls, and executes the Interaction tool's typed requests against the exact tab the person approved. It must never decide what to control, widen a grant, or touch a tab, group or window outside the approved target.

## Owns

- Profile pairing from the browser side: native-issued profile ID, stored credential, reconnect and `4401`/`4409` close handling ([Connect Chrome](../../docs/browser-extension.md#connect-chrome), [`specs/interaction.md`](../../specs/interaction.md)).
- Tab inventory, attach, observe, perform, preview, run, resume and detach for one granted tab, plus the favicon, badge and `YCoding control` group markers.
- The popup, the 340px mini panel and their visual rules in [`DESIGN.md`](./DESIGN.md).

It does not own consent, grants, permissions or enrollment authority (the Chrome native host, signed macOS helper and `apps/core/src/platform/interaction`), the stored profile digests (`apps/runtime`), or the older `browser.*` bridge ([`../chrome`](../chrome/AGENTS.md)).

## Layout

| Path | Responsibility |
| --- | --- |
| `manifest.json` | Permissions (`alarms`, `debugger`, `nativeMessaging`, `storage`, `tabs`, `tabGroups`), optional `downloads` (no `history`), `http://127.0.0.1/*` only, `incognito: not_allowed`, CSP with `connect-src ws://127.0.0.1:*`. |
| `service-worker.js` | Socket to `/api/interaction/chrome/connect` on the loopback service, one-click pairing, reconnect alarm and backoff, Chrome event listeners, request routing, the `safeCodes` error vocabulary. |
| `discovery.js` | Coalesced `service.address` lookups and explicit `profile.connect` calls to the `com.ycoding.extension` native host. |
| `controller.js` | Grant lifecycle: automatic approval (`autoProof`), leases, attended and Show me control, overlay, fences, pause, resume, stop, revocation; `ChromeFault` codes; `storedLink` validation. |
| `kernel.js` | Every debugger command and tab-group mutation; the `scriptMethods` allowlist; marker and group commands. |
| `page.js` | Functions injected into the page: marker `MARK`, accessibility tree projection, preview frames. |
| `script.js` | Session Script/Code runs in a hardened isolated world of the granted tab. |
| `flow.js`, `flow-page.js`, `flow-download.js` | Typed [Flow jobs](../../docs/browser-extension.md#google-flow-video-jobs), accessible composer controls, ordered uploads and original download tracking by exact Chrome ID. Optional `downloads` is checked just in time via `chrome.permissions.contains`, requested only from the popup's explicit `Allow Flow downloads` action, never during Connect, and never queried as broad history. Never search by filename or add debugger methods for transfer. |
| `redact.js` | Text redaction applied before a capture or log leaves the browser. |
| `popup.*`, `panel.*` | Popup and mini panel; each stylesheet embeds its `@font-face` data. |
| `icons/` | `idle-*` and `active-*` PNGs, derived from `assets/brand/ycoding-icon.svg` per `DESIGN.md` rule I4. |
| `*.d.ts` | Types for `page.js`, `redact.js` and `script.js`. |
| `test/` | Bun tests for each module, plus real-Chrome integration tests (`favicon-cleanup`, `attended-control`). |

## Rules

- One Connect is the only consent. A paired profile approves every attach (owned → a new inactive tab; tab → the selected tab of the last-focused window), Script and Code runs and confirm offers automatically, with no popup row. Irreversible actions are gated only by the Session's own permission mode. A tab inside a user-owned group is refused, never prompted for.
- The stored pairing reconnects by itself on service-worker wake, `runtime.onStartup`, `onInstalled` and the reconnect alarm, across Chrome and OS restarts. Only Forget this profile or a `4401` close ends it. Grants, debugger attachments, groups, captures and previews never survive a reconnect.
- A run's debugger commands are limited to `scriptMethods` in `kernel.js` and to the granted tab's top-level target. Do not add a `Target`, `Browser`, `Storage`, `Network`, navigation, screenshot or input method to that set; the isolation list in [Control in Chrome](../../docs/browser-extension.md#control-in-chrome) is the contract.
- Stop revokes action admission before it waits for Chrome cleanup. Cleanup is confirmed (favicon, badge, group) or reported as not confirmed; never report success on an unconfirmed detach.
- Never move a tab out of a user-owned group, activate a tab, focus a window or raise Chrome. Check the exact inactive tab at dispatch, including after asynchronous setup. A selected tab pauses with `user_takeover`; keep Resume and Stop available after the user switches away. A JavaScript dialog pauses control and is answered only by the person.
- Error codes sent to the service come from `safeCodes` in `service-worker.js`; any other failure becomes `unavailable`. Send no page text, URL queries or credentials in an error.
- Only a trusted Connect click in the popup starts pairing. Do not ask for or display an address or match code. Visual values live in `DESIGN.md` first, then in CSS, and `test/design-md.test.js` enforces both directions.
- `service-worker.js` is bundled by `script/chrome-extension.ts` from its imports. A new static file (HTML, CSS, icon) must be added to `interactionExtensionFiles` in `script/release-layout.ts`, which `script/install.test.ts` asserts against the installed folder.
- The wire to the service is defined in `specs/interaction.md` and `apps/core/src/platform/interaction`; change both sides in one change.
- Discovery refreshes automatic links on reconnect, preserves bound channels, and never pairs. The native host name, its methods and the reply shape are shared with `apps/runtime/src/bin/ycoding-chrome-host.rs` and the manifest `script/install.sh` registers; change all three in one change.

## Changing it

1. Add the failing case first. Grant, attended control, pause, stop and marker behavior goes in `test/interaction-chrome-controller.test.js` (fake `chrome` API, no browser); injected page functions in `test/script.test.js`; popup states in `test/popup.test.js`; redaction in `test/redact.test.js`.
2. Page-visible cleanup, favicon restoration, overlay and takeover in a real tab go in `test/favicon-cleanup.integration.test.js`; the packaged extension against a fake service and native host (pairing, restart, attended control) goes in `test/attended-control.integration.test.js`.
3. Edit `DESIGN.md` before any visible change; update `docs/browser-extension.md` for behavior the person sees and `specs/interaction.md` for the wire.
4. Mirror a wire or error-code change in `apps/core/src/platform/interaction` and its tests (`apps/core/tests/interaction_chrome.rs`, `interaction_chrome_live.rs`, `apps/runtime/tests/interaction_socket.rs`, `interaction_wire.rs`).

## Checks

```sh
bun test --cwd extensions/interaction-chrome ./test/interaction-chrome-controller.test.js ./test/discovery.test.js ./test/script.test.js ./test/popup.test.js ./test/redact.test.js ./test/design-md.test.js
browser="$(bun script/chrome-for-testing.ts .cache/chrome-for-testing)"
YCODING_TEST_ISOLATED_BROWSER_CHROME="$browser" bun test --cwd extensions/interaction-chrome ./test/favicon-cleanup.integration.test.js ./test/attended-control.integration.test.js
bun run lint
python3 ~/.agents/skills/daedalus/scripts/design_md.py lint extensions/interaction-chrome/DESIGN.md --strict
```

CI runs only `interaction-chrome-controller.test.js` ([`test.yml`](../../.github/workflows/test.yml)). The integration tests need a Chrome for Testing build (major 152 or newer) and starts local servers; run it locally. Native tab-strip pixels and Chrome's debugger infobar stay manual checks.
