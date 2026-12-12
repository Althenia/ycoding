# Web package guide

## Design rules

Read [`../../DESIGN.md`](../../DESIGN.md) and [`DESIGN.md`](./DESIGN.md) before changing web UI; their approved rules bind. `src/styles/design-md.test.ts` fails when `DESIGN.md` token values drift from `src/styles/tokens.css`, and `src/styles/contrast.test.ts` holds color pairs, including every scrollbar thumb state, to their ratios.

## Browser integration verification

`bun test` loads `test/solid-preload.ts` through `bunfig.toml` to compile JSX with the installed `vite-plugin-solid` compiler in SSR mode. Keep DOM rendering checks in the real-browser integration suites; the Bun source suites have no browser DOM.

Browser-driven checks are local-only integration tests and must not run from `src` unit suites or CI. From the repository root, provision the pinned Chrome for Testing build, then run selected product-state, responsive-layout, design-contract, or public-route files:

```sh
browser="$(bun script/chrome-for-testing.ts .cache/chrome-for-testing)"
YCODING_WEB_CHROME="$browser" bun test --cwd apps/web verify/public-fidelity.integration.test.ts
```

`YCODING_WEB_CHROME` is required. `script/chrome-for-testing.ts` owns the exact test-browser version and verifies the downloaded executable; local web/extension checks use that provisioner, not whichever Chrome is installed. Native paired-browser acceptance retains its installed Chrome host. Integration tests start local Vite servers and use Chrome DevTools Protocol without adding a package dependency. Remote fixture states use product scenario names; viewport dimensions and all other fixture query parameters remain explicit.

`verify/scrollbar.integration.test.ts` is the only suite that launches Chrome with visible scrollbars (`launchBrowser(..., { scrollbars: true })`). The other suites pass `--hide-scrollbars`, which hides styled scrollbars but still reserves `scrollbar-gutter`, so their geometry includes the reserved gutter; assert scrollbar rendering only in the visible-scrollbar suite.

Use native wheel, touch, keyboard, or jump controls to leave latest-follow before positioning a conversation reader. Do not use `scrollIntoView()` alone for this transition. Await the reader's visible navigation state before measuring hover, focus, or hit targets.

## Transcript selection, copy, overlay and links

`verify/transcript-interactions.integration.test.ts` drives native mouse drag, wheel, copy command, Escape and clicks against the remote fixture. Run it after changing `src/remote/ui/{virtual-rows,transcript-nav,transcript-copy,markdown,transcript-links,conversation}` or `verify/cdp.ts` (`bun test --cwd apps/web verify/transcript-interactions.integration.test.ts` with `YCODING_WEB_CHROME` set).

## Managed image reuse

Bound resolved managed-image reuse to 32 sources and 8 MiB of data-URL text, evicting least-recently used sources without invalidating mounted previews or lightboxes. Coalesce pending reads independently of that resolved budget; never abort a pending read for cache eviction. Preserve MIME validation, explicit retry, and selection/connection teardown. Evicted sources may be fetched again.

Run `bun test test/remote-image.test.ts src/remote/image-cache.test.ts` and the configured-Chrome `bun test verify/image-cache.integration.test.ts` after changing this cache or its ownership.

## Prompt delivery and reconnect stability

Prompt, command and skill submissions stay accepted while offline, reconnecting or loading placement: the composer releases its draft immediately into an optimistic user bubble with the animated `.delivery-status__dots` receipt, queues the send under its stable idempotent `messageID`, reconciles against reloaded snapshot and pending state on reconnect, and retries automatically with bounded backoff without rendering red send-error strips or error toasts.

Reopen, close, offline hold/wake and same-device reconnect transitions batch state updates atomically and retain last-confirmed rail, carousel, catalog, team, todo, workspace, MCP App, interaction and captured-change state while revalidating in the background.

The store's `live` state (`loading`, `live`, `recovering`, `unavailable`, a `verified` flag and the observed cause) owns selected-Session recovery. One subscription attempt runs per connection and selection; a lost track, a reconnect, the machine's `status` frame or `inventoryInvalidated` resumes a recovering Session, and a refusal that names the Session (`not_found`, `unauthorized`, `forbidden`, `session_not_allowed`) waits for `inventoryInvalidated` or a reopen. Nothing polls while the machine is away. The transport settles a typed `AGENT_UNAVAILABLE` at once (offline reporting depends on it), settles a typed `OUTCOME_UNKNOWN` as unknown without replay, and never repeats a read a dropped connection cut off: an older connector closes the connection on an operation it does not know. Run `bun test src/remote/recovery.test.ts src/remote/transport-resend.test.ts src/remote/store.test.ts` after changing this lifecycle.

Only the head snapshot for the current connection, selected Session, and live subscription completes hydration. History pages never complete hydration. Reuse paged history only when the new head overlaps a previously confirmed row from the same Session and source epoch. A new source epoch replaces the old projection and its cursors, even if the new watermark is lower. Public durable sequences can skip; a skip alone does not trigger repair. Inventory notifications coalesce into watermark probes. A failed probe or a watermark already covered by the view does not trigger a head read. If a repair fails, a later probe can retry against the same newer watermark.

Record one `transcript.load` sample when an owned head is applied, including ordinary opens, switches and reloads. The sample times the head read through application, not browser paint; canceled or obsolete heads and older pages do not contribute a completion sample. Machine uploads use the existing telemetry consent and batch rules.

A conditional head match keeps the confirmed rows and older cursor and applies the returned Session header and watermark. The store offers a saved validator only for the same machine, Session, source and requested limit while its canonical window is intact; history pages never carry a validator. Transcript edits, compaction and discarded windows invalidate it. A peer that ignores the optional field returns an ordinary full head.

## Fatal records

`src/boot.tsx` and `src/lib/crash.ts` record a failed start (`boot`) or an unhandled root render failure (`root_render`) as a bounded, fixed-field entry under `localStorage["ycoding.crash"]`, once per page load, and rethrow the original error. Never store an error message, stack, URL, route or payload there, and never record an error an inner boundary handled. Run `bun test src/boot.test.tsx`; the record's contract is in [Crash records](../../docs/runtime.md#crash-records).
