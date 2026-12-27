# Meeting live page guide

`extensions/meeting/view` is the static page the Meeting bridge serves at `/view`: one-click page-owned tab capture and a lifecycle reading sheet. It must never hold a credential beyond memory, call anything but the bridge's `/view/*` routes, or load a remote resource.

## Owns

- The page assets and their rules: [`DESIGN.md`](./DESIGN.md) (rules V1 to V11) is binding; read it and its inherited root [`../../../DESIGN.md`](../../../DESIGN.md) before a visual change.
- Not the routes, limits, credentials or CSP the server sends; those are in `apps/core/src/meeting/bridge.rs` and specified in [Bridge contract](../../../docs/meeting-intelligence.md#bridge-contract).

## Layout

| Path | Responsibility |
| --- | --- |
| `index.html`, `style.css` | Markup and styles using the documented tokens. |
| `app.js` | Start routing (native or tab), state polling, rendering, chat-note consent, Ask, owner settings, Stop dialog. |
| `model.js` | Pure view-model helpers: credential parsing from the URL fragment, formatting, request payloads, `startPlan` (native or tab Start label and hint). |
| `capture.js`, `delivery.js`, `worklet.js` | Tab and microphone capture, ordered PCM delivery with backpressure and heartbeats, the audio worklet. |
| `fonts.css` | Generated embedded Geist faces; never edit by hand. |
| `build-fonts.ts` | Generator for `fonts.css` from `assets/brand/fonts`. |
| `assets.ts`, `*.d.ts` | TypeScript asset map and `viewPolicy`; types for the JS modules. |

## Rules

- The Rust runtime embeds these files with `include_str!` in `apps/core/src/meeting/assets.rs` (`style.css` is served as `fonts.css` + `style.css`, plus `ycoding-mark.svg` from `assets/brand`). A new or renamed asset needs its route in `assets.rs` and its entry in `assets.ts` in the same change, and a rebuild of `ycoding-core` before it is served.
- The content security policy is one string in two places: `policy` in `assets.rs` and `viewPolicy` in `assets.ts`. Keep them identical and never widen `default-src 'none'`, `connect-src 'self'` or `font-src data:`.
- The view key comes only from a single canonical `#key=` fragment field, is removed from history on load, and stays in memory. The owner key is a separate credential and never persists.
- A request from a client is not consent. Start on the private host page confirms the selected source and microphone for that meeting only. An explicit `meet-tab` choice uses tab sharing even on a native-capable host. Never substitute a different source when the selected one is unavailable. Without a requested source, when the runtime reports `audio.native` and the microphone is unchecked, Start sends `startNative` and the runtime captures macOS system audio; the page opens no picker. A `native_permission_denied`, `native_unsupported` or `native_failed` reply records nothing and never falls back silently: only the explicit "Share a tab instead" button opens the tab picker. Frames are float32LE PCM of at most one second; an unknown delivery outcome stops capture and is never replayed.
- Render only reported facts: absent metrics read Unreported, and no completion percentages, lag or citations are invented.
- Regenerate fonts only with `bun view/build-fonts.ts` from `extensions/meeting`, and keep the SIL notice. Change `DESIGN.md` values before CSS, and obtain approval before changing design values.

## Changing it

1. Add the failing case first: pure logic in `test/view.test.ts`; token, asset and CSP drift in `test/view-design.test.ts`; real Chrome flows in `test/view.integration.test.ts` and `test/owner-settings-browser.integration.test.ts`.
2. Add the Rust case in `apps/core/tests/meeting_bridge.rs` when served assets, headers or routes change (for example `default_bridge_serves_the_embedded_live_page_without_host_asset_configuration`).
3. Update `DESIGN.md` rules and `docs/meeting-intelligence.md` in the same change.

## Checks

```sh
cargo test --locked -p ycoding-core --test meeting_bridge
bun run lint
python3 ~/.agents/skills/daedalus/scripts/design_md.py lint extensions/meeting/view/DESIGN.md --strict
```

`test/view.test.ts` and `test/view-design.test.ts` are the checks `DESIGN.md` names. They run through the `@ycoding-ai/meeting` package, whose dependencies this checkout does not provide (see [the package guide](../AGENTS.md#rules)), so they need that environment. The integration tests need `YCODING_TEST_ISOLATED_BROWSER_CHROME` set to the Chrome for Testing build that `bun script/chrome-for-testing.ts <directory>` provisions.
